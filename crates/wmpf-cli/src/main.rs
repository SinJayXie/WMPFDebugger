// wmpf-cli main flow:
// CLI -> logger -> ws servers -> process discovery -> DLL injector + IPC server
//
// Replaces the old Frida frida_server with:
//   - injector.rs: remote DLL injection via Windows API
//   - ipc_server.rs: Named Pipe-based log & control channel

mod cli;
mod logger;
mod injector;
mod ipc_server;

use std::fs;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;

use cli::parse_cli_options;
use logger::Logger;

use wmpf_net::router::Router;
use wmpf_net::debug_server::DebugServer;
use wmpf_net::cdp_server::CdpServer;

use wmpf_hook::process::discover_target;

use windows::Win32::Foundation::HANDLE;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let options = parse_cli_options().unwrap_or_else(|e| {
        eprintln!("{}", e);
        std::process::exit(1);
    });

    let logger = Logger::new();
    let router = Arc::new(tokio::sync::Mutex::new(Router::new()));

    // Start WebSocket servers
    let mut debug_server = DebugServer::new(options.debug_port, router.clone());
    let cdp_server = CdpServer::new(options.cdp_port, router.clone());

    let _debug_handle = tokio::spawn(async move { debug_server.run().await });
    let _cdp_handle = tokio::spawn(async move { cdp_server.run().await });

    // Discover target process
    if options.auto_detect {
        logger.info("[hook] auto-detect mode enabled");
    }
    logger.info("[hook] discovering WeChatAppEx...");
    let target = match discover_target(options.auto_detect) {
        Ok(t) => {
            logger.info(&format!("[hook] WMPF version: {}", t.version));
            logger.info(&format!(
                "[hook] target module: {} @ 0x{:X}",
                t.module_name, t.module_base
            ));
            if options.auto_detect {
                if let Ok(json) = serde_json::to_string_pretty(&t.config) {
                    logger.info(&format!("[hook] detected config:\n{}", json));
                    let out_path = format!("config/addresses.{}.json", t.version);
                    if fs::write(&out_path, format!("{}\n", json)).is_ok() {
                        logger.info(&format!("[hook] config saved to {}", out_path));
                    }
                }
            }
            t
        }
        Err(e) => {
            logger.error(&format!("[hook] process discovery failed: {}", e));
            return Ok(());
        }
    };

    // Check that the DLL exists
    if !fs::metadata(&options.dll_path).is_ok() {
        logger.error(&format!(
            "[main] wmpf_agent.dll not found at: {}",
            options.dll_path
        ));
        logger.error("[main] build wmpf-agent crate first, or use --dll-path to specify path");
        return Ok(());
    }

    // ---- Create IPC server ----
    let ipc = ipc_server::IpcServer::create(target.pid)?;
    let pipe_name = ipc.pipe_name().to_string();
    logger.info(&format!("[main] IPC pipe: {}", pipe_name));

    // ---- Build shared config JSON ----
    let config_json = injector::build_config_json(&pipe_name, &target.module_name, &target.config)?;
    logger.info(&format!(
        "[main] config: module={}, cdp_off={}, load_off={}, cast_to_json={:?}, scene={:?}, mini_config={}",
        target.module_name,
        target.config.cdp_filter_hook_offset,
        target.config.load_start_hook_offset,
        target.config.cast_to_json_hook_offset,
        target.config.scene_offsets,
        target.config.mini_app_config_struct_offsets.is_some(),
    ));

    // ---- Inject DLL ----
    logger.info("[main] injecting wmpf_agent.dll...");
    let injection = unsafe {
        injector::inject(target.pid, &options.dll_path, &config_json)
    }
    .map_err(|e| {
        logger.error(&format!("[main] injection failed: {}", e));
        e
    })?;
    logger.info("[main] DLL injected, agent_init thread started");

    // ---- Accept IPC connection ----
    logger.info("[main] waiting for agent IPC connection...");
    ipc.wait_for_client()?;
    logger.info("[main] agent connected via IPC");

    // ---- Setup log channel ----
    let (log_tx, log_rx) = mpsc::channel::<String>();
    let running = Arc::new(AtomicBool::new(true));

    // Start log relay thread (blocking pipe read)
    let debug_hook = options.debug_hook;
    let _log_rx_handle = tokio::spawn(async move {
        loop {
            match log_rx.recv() {
                Ok(msg) => {
                    if debug_hook {
                        println!("{}", msg);
                    }
                }
                Err(_) => break,
            }
        }
    });

    // Start IPC read thread (non-blocking polling)
    let ipc_pipe_handle = ipc.pipe_handle_raw();
    // HANDLE wraps *mut c_void which is !Send. Pass the raw value and cast back in the thread.
    let raw_pipe: isize = ipc_pipe_handle.0 as isize;
    let running_ipc = running.clone();
    let log_tx_ipc = log_tx.clone();
    let _ipc_read_handle = std::thread::spawn(move || {
        let ipc_pipe_handle = HANDLE(raw_pipe as *mut std::ffi::c_void);
        let mut buf = vec![0u8; 4096];
        loop {
            if !running_ipc.load(Ordering::Relaxed) {
                break;
            }
            unsafe {
                // Peek first to avoid blocking in ReadFile
                let mut available = 0u32;
                let peek_result = windows::Win32::System::Pipes::PeekNamedPipe(
                    ipc_pipe_handle,
                    None,
                    0,
                    None,
                    Some(&mut available),
                    None,
                );
                match peek_result {
                    Ok(_) if available > 0 => {
                        let mut read = 0u32;
                        let result = windows::Win32::Storage::FileSystem::ReadFile(
                            ipc_pipe_handle,
                            Some(&mut buf),
                            Some(&mut read),
                            None,
                        );
                        match result {
                            Ok(_) if read == 0 => {
                                let _ = log_tx_ipc.send("[ipc] agent disconnected".to_string());
                                break;
                            }
                            Ok(_) => {
                                let data = String::from_utf8_lossy(&buf[..read as usize]);
                                for line in data.lines() {
                                    if line.is_empty() {
                                        continue;
                                    }
                                    if let Ok(parsed) =
                                        serde_json::from_str::<serde_json::Value>(line)
                                    {
                                        if parsed
                                            .get("type")
                                            .and_then(|v| v.as_str())
                                            == Some("ack_shutdown")
                                        {
                                            let _ = log_tx_ipc
                                                .send("[ipc] agent acknowledged shutdown".to_string());
                                            break;
                                        }
                                        if let Some(msg) =
                                            parsed.get("msg").and_then(|v| v.as_str())
                                        {
                                            let _ = log_tx_ipc.send(msg.to_string());
                                        }
                                    }
                                }
                            }
                            Err(_) => {
                                break;
                            }
                        }
                    }
                    Ok(_) => {
                        // No data available, sleep briefly then check running flag again
                    }
                    Err(_) => {
                        // Pipe broken/closed
                        break;
                    }
                }
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    });

    let _ = log_tx.send("[main] agent running, open any miniapp to trigger hooks".to_string());

    // Wait for Ctrl+C
    tokio::signal::ctrl_c().await.ok();
    logger.info("[main] Ctrl+C received, shutting down...");

    // ---- Shutdown sequence ----
    // 1. Stop IPC relay FIRST, so it doesn't consume the shutdown message
    //    before the agent's event loop gets a chance to read it.
    running.store(false, Ordering::Relaxed);
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;

    // 2. Send shutdown command via IPC (now only the agent will read it)
    logger.info("[main] sending shutdown to agent...");
    if let Err(e) = ipc.send_shutdown() {
        logger.error(&format!("[main] failed to send shutdown: {}", e));
    }

    // 3. Wait for agent_init thread to exit (max 5s)
    logger.info("[main] waiting for agent thread to exit...");
    unsafe {
        let _wait_result = windows::Win32::System::Threading::WaitForSingleObject(
            injection.agent_thread,
            5000,
        );
        let mut exit_code = 0u32;
        let _ = windows::Win32::System::Threading::GetExitCodeThread(
            injection.agent_thread,
            &mut exit_code,
        );
        logger.info(&format!("[main] agent thread exited with code: {}", exit_code));
    }

    // 4. Unload DLL
    logger.info("[main] unloading DLL...");
    unsafe {
        if let Err(e) = injector::unload(&injection) {
            logger.error(&format!("[main] DLL unload warning: {}", e));
        }
    }

    logger.info("[main] shutdown complete");
    Ok(())
}
