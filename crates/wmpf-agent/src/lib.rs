//! wmpf-agent — frida-gum based hook agent DLL.
//!
//! Injected into the target WMPF process. Provides two exported entry points:
//! - `DllMain`: Minimal initialization, strictly limited operations.
//! - `agent_init`: Real business logic entry, called via CreateRemoteThread.
//!
//! Safety-critical: DllMain is under Loader Lock, `panic = "abort"` in release.

mod hooks;
mod ipc;

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

use hooks::{install_hooks, AgentConfig};
use ipc::IpcClient;

// ---- DLL attach flag ----
static ATTACHED: AtomicBool = AtomicBool::new(false);

/// DllMain — minimal initialization under Loader Lock.
///
/// # Safety
/// Called by Windows loader during DLL load/unload. Only atomic operations
/// and DisableThreadLibraryCalls are safe here.
#[no_mangle]
extern "system" fn DllMain(
    hinst: windows::Win32::Foundation::HINSTANCE,
    reason: u32,
    _reserved: *mut c_void,
) -> windows::Win32::Foundation::BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    const DLL_PROCESS_DETACH: u32 = 0;

    match reason {
        DLL_PROCESS_ATTACH => {
            unsafe {
                let _ = windows::Win32::System::LibraryLoader::DisableThreadLibraryCalls(hinst);
            }
            ATTACHED.store(true, Ordering::Release);
            windows::Win32::Foundation::BOOL::from(true)
        }
        DLL_PROCESS_DETACH => {
            ATTACHED.store(false, Ordering::Release);
            windows::Win32::Foundation::BOOL::from(true)
        }
        _ => windows::Win32::Foundation::BOOL::from(true),
    }
}

/// Read JSON config from shared memory.
///
/// Layout: [4 bytes LE: json_len (u32)] [json_len bytes: UTF-8 JSON]
fn read_config_from_shared_memory(param: *mut c_void) -> Result<AgentConfig, String> {
    if param.is_null() {
        return Err("shared memory param is null".to_string());
    }

    unsafe {
        let ptr = param as *const u8;
        let json_len = u32::from_le_bytes([
            *ptr,
            *ptr.add(1),
            *ptr.add(2),
            *ptr.add(3),
        ]) as usize;

        if json_len == 0 || json_len > 65536 {
            return Err(format!("invalid json_len: {}", json_len));
        }

        let json_bytes = std::slice::from_raw_parts(ptr.add(4), json_len);
        let json_str = std::str::from_utf8(json_bytes)
            .map_err(|e| format!("invalid UTF-8 in shared config: {}", e))?;

        serde_json::from_str(json_str)
            .map_err(|e| format!("failed to parse agent config JSON: {}", e))
    }
}

/// Main agent entry point, called via CreateRemoteThread.
///
/// Runs on an independent thread, NOT under Loader Lock.
/// Executes: read config → init Gum → connect IPC → install hooks → event loop.
///
/// Returns 0 on clean shutdown, non-zero error code on failure.
#[no_mangle]
pub extern "system" fn agent_init(param: *mut c_void) -> u32 {
    // Install panic hook: prevent unwind from crossing FFI boundary.
    // Even with panic="abort", this is defense-in-depth.
    std::panic::set_hook(Box::new(|info| {
        let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
            s.to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "unknown panic".to_string()
        };
        // Best-effort: write to stderr (may not be visible, but worth trying)
        eprintln!("[agent] PANIC: {}", msg);
    }));

    // 1. Read config from shared memory
    let config = match read_config_from_shared_memory(param) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[agent] failed to read config: {}", e);
            return 1;
        }
    };

    // 2. Connect Named Pipe IPC
    let ipc = match IpcClient::connect(&config.pipe_name) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[agent] failed to connect IPC: {}", e);
            return 3;
        }
    };

    ipc.try_send_log(&format!("[agent] connected to pipe: {}", config.pipe_name));
    ipc.try_send_log(&format!(
        "[agent] target module: {}, cdp_filter_offset: {:#x}, load_start_offset: {:#x}, scene_offsets: {:?}",
        config.target_module,
        config.cdp_filter_hook_offset,
        config.load_start_hook_offset,
        config.scene_offsets,
    ));

    // 4. Install hooks
    let _hook_set = match install_hooks(&config, &ipc) {
        Ok(h) => h,
        Err(e) => {
            ipc.try_send_log(&format!("[agent] hook install failed: {}", e));
            return 4;
        }
    };

    ipc.try_send_log("[agent] hooks installed, entering event loop...");

    // 5. Heartbeat + event loop: poll for shutdown signal from Host
    //    Patch counters are reported here (never from hook callbacks) so the
    //    hot path stays free of pipe I/O, mirroring hook.js's send() feedback.
    let mut last_stats = hooks::patch_stats();
    loop {
        // Non-blocking peek for shutdown command
        let mut available = 0u32;
        let peek_result = unsafe {
            windows::Win32::System::Pipes::PeekNamedPipe(
                ipc.pipe,
                None,
                0,
                None,
                Some(&mut available),
                None,
            )
        };

        let mut shutdown_received = false;
        if peek_result.is_ok() && available > 0 {
            let mut buf = vec![0u8; 1024];
            unsafe {
                let mut read = 0u32;
                let result = windows::Win32::Storage::FileSystem::ReadFile(
                    ipc.pipe,
                    Some(&mut buf),
                    Some(&mut read),
                    None,
                );

                if result.is_ok() && read > 0 {
                    let data = String::from_utf8_lossy(&buf[..read as usize]);
                    for line in data.lines() {
                        if line.contains("\"shutdown\"") && !line.contains("ack_shutdown") {
                            ipc.try_send_log("[agent] received shutdown signal");
                            ipc.send_ack_shutdown();
                            shutdown_received = true;
                            break;
                        }
                    }
                }
            }
        }

        if shutdown_received {
            // _hook_set will be dropped here, triggering HookSet::drop → detach
            return 0;
        }

        // Send heartbeat every ~500ms
        let stats = hooks::patch_stats();
        if stats != last_stats {
            ipc.try_send_log(&format!(
                "[hook] onload={} scene_patched={} ws={} mode={} resolve_failed={} scene_rejected={} last_scene={} | a1={:#x} p1={:#x} p2={:#x} p3={:#x} fail_step={}",
                stats.onload_calls,
                stats.scene_patched,
                stats.ws_patched,
                stats.mode_patched,
                stats.resolve_failed,
                stats.scene_rejected,
                stats.last_scene,
                stats.chain_a1,
                stats.chain_p1,
                stats.chain_p2,
                stats.chain_p3,
                stats.chain_fail_step
            ));
            last_stats = stats;
        }
        ipc.try_send_heartbeat();
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
}
