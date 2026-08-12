//! IPC Client: Named Pipe client for communication with wmpf-cli Host.
//!
//! Uses `\\.\pipe\WMPFDebugger_{pid}` pipe name.
//! Protocol: JSON lines delimited by newline.

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING,
};
use windows::Win32::Foundation::GENERIC_READ;
use windows::Win32::Foundation::GENERIC_WRITE;
use windows::core::PCWSTR;

/// IPC Client that connects to the Host's Named Pipe server.
pub struct IpcClient {
    pub(crate) pipe: HANDLE,
}

// SAFETY: HANDLE is a raw pointer, copying it is safe within the same process.
// The handle is closed by the original IpcClient's Drop.
impl Clone for IpcClient {
    fn clone(&self) -> Self {
        IpcClient { pipe: self.pipe }
    }
}

impl IpcClient {
    /// Connect to the Host Named Pipe server.
    /// Retries with backoff since the server may not be ready yet.
    pub fn connect(pipe_name: &str) -> Result<Self, String> {
        let wide_name: Vec<u16> = pipe_name
            .encode_utf16()
            .chain(std::iter::once(0))
            .collect();

        // Retry loop: Host pipe server may still be creating the pipe
        let max_retries = 30;
        for attempt in 0..max_retries {
            let handle = unsafe {
                CreateFileW(
                    PCWSTR::from_raw(wide_name.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_READ | FILE_SHARE_WRITE,
                    None,
                    OPEN_EXISTING,
                    Default::default(),
                    None,
                )
            };

            match handle {
                Ok(h) if h != INVALID_HANDLE_VALUE => {
                    return Ok(IpcClient { pipe: h });
                }
                _ => {
                    if attempt == max_retries - 1 {
                        return Err(format!(
                            "failed to connect to pipe '{}' after {} attempts",
                            pipe_name, max_retries
                        ));
                    }
                    std::thread::sleep(std::time::Duration::from_millis(200));
                }
            }
        }

        unreachable!()
    }

    /// Send a log message: non-blocking, best-effort. Failure is silently ignored
    /// to prevent hook callbacks from being disrupted.
    pub fn try_send_log(&self, msg: &str) {
        let json = serde_json::json!({
            "type": "log",
            "msg": msg
        })
        .to_string();
        let mut payload = json.into_bytes();
        payload.push(b'\n');

        unsafe {
            let mut written = 0u32;
            let _ = windows::Win32::Storage::FileSystem::WriteFile(
                self.pipe,
                Some(&payload),
                Some(&mut written),
                None,
            );
        }
    }

    /// Send heartbeat message.
    pub fn try_send_heartbeat(&self) {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let json = serde_json::json!({
            "type": "heartbeat",
            "ts": ts
        })
        .to_string();
        let mut payload = json.into_bytes();
        payload.push(b'\n');

        unsafe {
            let mut written = 0u32;
            let _ = windows::Win32::Storage::FileSystem::WriteFile(
                self.pipe,
                Some(&payload),
                Some(&mut written),
                None,
            );
        }
    }

    /// Send ack_shutdown response.
    pub fn send_ack_shutdown(&self) {
        let json = r#"{"type":"ack_shutdown"}"#.to_string();
        let mut payload = json.into_bytes();
        payload.push(b'\n');

        unsafe {
            let mut written = 0u32;
            let _ = windows::Win32::Storage::FileSystem::WriteFile(
                self.pipe,
                Some(&payload),
                Some(&mut written),
                None,
            );
        }
    }
}

impl Drop for IpcClient {
    fn drop(&mut self) {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(self.pipe);
        }
    }
}
