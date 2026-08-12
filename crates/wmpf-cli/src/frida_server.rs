// Frida-based hook engine — 100% replication of index.ts frida_server (L139-238)
// Uses the frida Rust crate to attach, load hook.js, and route messages.
// Replaces the DebugActiveProcess + INT3 SetThreadContext approach.

use anyhow::{Context, Result};
use frida::{DeviceManager, Message, ScriptHandler, ScriptOption};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

/// ScriptHandler that routes Frida messages to our log channel
struct FridaLogger {
    log_tx: Sender<String>,
}

impl ScriptHandler for FridaLogger {
    fn on_message(&mut self, message: Message, _data: Option<Vec<u8>>) {
        match message {
            Message::Error(msg) => {
                let _ = self.log_tx.send(format!(
                    "[frida client] error: {} ({}:{})\n{}",
                    msg.description,
                    msg.line_number,
                    msg.column_number,
                    msg.stack,
                ));
            }
            Message::Log(msg) => {
                let _ = self.log_tx.send(format!(
                    "[frida] [{:?}] {}",
                    msg.level,
                    msg.payload
                ));
            }
            Message::Send(msg) => {
                let _ = self.log_tx.send(format!(
                    "[frida client] {}",
                    msg.payload.result
                ));
            }
            Message::Other(val) => {
                let _ = self.log_tx.send(format!("[frida] unknown message: {:?}", val));
            }
        }
    }
}

/// Run the Frida hook. Blocks until `running` becomes false (set by Ctrl+C handler).
pub fn run_frida_hook(
    pid: u32,
    config_json: &str,
    hook_script: &str,
    log_tx: Sender<String>,
    running: Arc<AtomicBool>,
) -> Result<()> {
    // Build the final script with config embedded
    let script_content = hook_script.replace("@@CONFIG@@", config_json);

    // Initialize Frida
    let frida = unsafe { frida::Frida::obtain() };
    let device_manager = DeviceManager::obtain(&frida);
    let device = device_manager
        .get_local_device()
        .context("Frida: failed to get local device")?;

    let session = device
        .attach(pid)
        .context(format!("Frida: failed to attach to PID {}", pid))?;

    let mut options = ScriptOption::default();
    let mut script = session
        .create_script(&script_content, &mut options)
        .context("Frida: failed to create script")?;

    // Set up message handler
    let handler = FridaLogger {
        log_tx: log_tx.clone(),
    };
    script
        .handle_message(handler)
        .context("Frida: failed to set message handler")?;

    // Load the script (this is where hooks get installed)
    script.load().context("Frida: failed to load script")?;

    let _ = log_tx.send(format!("[frida] script loaded, pid: {}", pid));
    let _ = log_tx.send("[frida] you can now open any miniapps".to_string());

    // Keep alive until Ctrl+C
    while running.load(Ordering::Relaxed) {
        std::thread::sleep(std::time::Duration::from_millis(100));
    }

    // Cleanup: unload script, detach session
    let _ = script.unload();
    let _ = session.detach();
    let _ = log_tx.send("[frida] detached".to_string());

    Ok(())
}
