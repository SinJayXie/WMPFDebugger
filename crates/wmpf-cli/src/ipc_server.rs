//! IPC Server: Host-side Named Pipe server for communication with wmpf-agent.
//!
//! Pipe name: `\\.\pipe\WMPFDebugger_{pid}`
//! Protocol: JSON lines delimited by newline.
//! Direction:
//!   Agent → Host: {"type":"log","msg":"..."}, {"type":"heartbeat","ts":...}, {"type":"ack_shutdown"}
//!   Host → Agent: {"type":"shutdown"}

use anyhow::{Context, Result};
use std::sync::mpsc::Sender;
use std::sync::atomic::{AtomicBool, Ordering};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows::Win32::Storage::FileSystem::{FILE_FLAGS_AND_ATTRIBUTES, WriteFile};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe,
    PIPE_READMODE_MESSAGE, PIPE_TYPE_MESSAGE, PIPE_WAIT,
};
use windows::core::PCWSTR;

/// Host-side IPC server for communication with the injected agent.
pub struct IpcServer {
    pipe_name: String,
    pipe_handle: HANDLE,
}

impl IpcServer {
    /// Create a named pipe server for a given process ID.
    pub fn create(pid: u32) -> Result<Self> {
        let pipe_name = format!(r"\\.\pipe\WMPFDebugger_{}", pid);
        let wide_name: Vec<u16> = pipe_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        let pipe_handle = unsafe {
            CreateNamedPipeW(
                PCWSTR::from_raw(wide_name.as_ptr()),
                FILE_FLAGS_AND_ATTRIBUTES(3), // PIPE_ACCESS_DUPLEX
                PIPE_TYPE_MESSAGE | PIPE_READMODE_MESSAGE | PIPE_WAIT,
                1,    // max instances
                4096, // out buffer size
                4096, // in buffer size
                0,    // default timeout
                None, // default security
            )
        };

        if pipe_handle == INVALID_HANDLE_VALUE {
            anyhow::bail!("CreateNamedPipeW returned INVALID_HANDLE_VALUE");
        }

        Ok(IpcServer {
            pipe_name: pipe_name.clone(),
            pipe_handle,
        })
    }

    /// Get the pipe name (used for config shared memory).
    pub fn pipe_name(&self) -> &str {
        &self.pipe_name
    }

    /// Wait for the agent to connect, with a bounded timeout so a failed
    /// injection can't leave the host blocked forever.
    pub fn wait_for_client(&self) -> Result<()> {
        // ERROR_PIPE_CONNECTED: a client connected between CreateNamedPipeW
        // and ConnectNamedPipe. That is success, not an error.
        const ERROR_PIPE_CONNECTED: u32 = 535;

        // HANDLE is not Send; hand the raw value to the worker thread.
        let raw = self.pipe_handle.0 as isize;
        // Result<(), win32 error code>
        let (tx, rx) = std::sync::mpsc::channel::<std::result::Result<(), u32>>();
        std::thread::spawn(move || {
            let handle = HANDLE(raw as *mut std::ffi::c_void);
            let outcome = unsafe {
                match ConnectNamedPipe(handle, None) {
                    Ok(_) => Ok(()),
                    Err(e) => {
                        // Win32 failures arrive as HRESULT_FROM_WIN32(code):
                        // the original code lives in the low 16 bits.
                        let win32 = e.code().0 as u32 & 0xFFFF;
                        if win32 == ERROR_PIPE_CONNECTED {
                            Ok(())
                        } else {
                            Err(win32)
                        }
                    }
                }
            };
            let _ = tx.send(outcome);
        });

        match rx.recv_timeout(std::time::Duration::from_secs(30)) {
            Ok(Ok(())) => Ok(()),
            Ok(Err(code)) => anyhow::bail!("ConnectNamedPipe failed (win32 error {})", code),
            Err(_) => anyhow::bail!("timed out after 30s waiting for agent IPC connection"),
        }
    }

    /// Send the shutdown command to the agent.
    pub fn send_shutdown(&self) -> Result<()> {
        let json = r#"{"type":"shutdown"}"#;
        let mut payload = json.as_bytes().to_vec();
        payload.push(b'\n');

        unsafe {
            let mut written = 0u32;
            WriteFile(
                self.pipe_handle,
                Some(&payload),
                Some(&mut written),
                None,
            )
            .context("WriteFile shutdown failed")?;
        }
        Ok(())
    }

    /// Read from the pipe into a buffer.
    /// Returns the number of bytes read, or 0 if the pipe is closed.
    #[allow(dead_code)]
    pub fn read_pipe(&self, buf: &mut [u8]) -> Result<u32> {
        unsafe {
            let mut read = 0u32;
            let result = windows::Win32::Storage::FileSystem::ReadFile(
                self.pipe_handle,
                Some(buf),
                Some(&mut read),
                None,
            );

            match result {
                Ok(_) => Ok(read),
                Err(e) => {
                    // Pipe broken/closed is expected during shutdown
                    anyhow::bail!("ReadFile failed: {:?}", e);
                }
            }
        }
    }

    pub fn pipe_handle_raw(&self) -> HANDLE {
        self.pipe_handle
    }
}

impl Drop for IpcServer {
    fn drop(&mut self) {
        unsafe {
            let _ = DisconnectNamedPipe(self.pipe_handle);
            let _ = CloseHandle(self.pipe_handle);
        }
    }
}

/// Read logs from the pipe server and relay them to a log channel.
/// Runs in a loop until `running` is false.
#[allow(dead_code)]
pub fn relay_logs_loop(
    ipc: &IpcServer,
    log_tx: &Sender<String>,
    running: &AtomicBool,
) {
    let mut buf = vec![0u8; 4096];
    while running.load(Ordering::Relaxed) {
        match ipc.read_pipe(&mut buf) {
            Ok(0) => {
                // Pipe closed by agent
                let _ = log_tx.send("[ipc] agent disconnected".to_string());
                break;
            }
            Ok(n) => {
                let data = String::from_utf8_lossy(&buf[..n as usize]);
                for line in data.lines() {
                    if line.is_empty() {
                        continue;
                    }
                    // Parse JSON to check message type
                    if let Ok(parsed) = serde_json::from_str::<serde_json::Value>(line) {
                        if parsed.get("type").and_then(|v| v.as_str()) == Some("ack_shutdown") {
                            let _ = log_tx.send("[ipc] agent acknowledged shutdown".to_string());
                            break;
                        }
                        if let Some(msg) = parsed.get("msg").and_then(|v| v.as_str()) {
                            let _ = log_tx.send(msg.to_string());
                        }
                    }
                }
            }
            Err(e) => {
                if running.load(Ordering::Relaxed) {
                    let _ = log_tx.send(format!("[ipc] read error: {}", e));
                }
                break;
            }
        }
    }
}
