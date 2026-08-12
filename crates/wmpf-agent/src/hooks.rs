//! frida-gum Hook implementations migrated from hook.js.
//!
//! Uses the `InvocationListener` trait-based API from frida-gum 0.17.
//!
//! Two hooks are installed:
//! 1. CDPFilter hook — patches the CDP filter check in the target.
//! 2. OnLoadStart hook — modifies scene loading behavior.

use frida_gum::interceptor::{Interceptor, InvocationContext, InvocationListener, Listener};
use frida_gum::{Gum, NativePointer, Process};
use serde::Deserialize;
use std::cell::UnsafeCell;

use crate::ipc::IpcClient;

// ---- Shared memory config ----

#[derive(Debug, Deserialize, Clone)]
pub struct AgentConfig {
    pub pipe_name: String,
    pub target_module: String,
    pub cdp_filter_hook_offset: usize,
    pub load_start_hook_offset: usize,
    pub scene_offsets: Vec<u32>,
}

// ---- Thread-local storage for enter/leave context passing ----
thread_local! {
    static CDP_FILTER_INPUT: UnsafeCell<usize> = const { UnsafeCell::new(0) };
}

// ---- CDPFilter Listener ----

/// CDPFilter hook: patches the CDP filter check.
/// No I/O in hook callbacks — they run on arbitrary threads and
/// blocking I/O (pipe WriteFile) would freeze the target process.
struct CdpFilterListener;

impl InvocationListener for CdpFilterListener {
    fn on_enter(&mut self, context: InvocationContext) {
        // arg(0) = rcx on x64 Windows
        let rcx = context.arg(0);
        CDP_FILTER_INPUT.with(|cell| {
            unsafe { *cell.get() = rcx };
        });
    }

    fn on_leave(&mut self, _context: InvocationContext) {
        let rcx = CDP_FILTER_INPUT.with(|cell| unsafe { *cell.get() });
        if rcx == 0 {
            return;
        }

        // Read pointer at rcx address (inputValue in JS)
        let input_value = unsafe { *(rcx as *const usize) };
        if input_value == 0 {
            return;
        }
        // inputValue + 8
        let ptr_plus_8 = (input_value + 8) as *const u32;
        if ptr_plus_8.is_null() {
            return;
        }

        let val = unsafe { *ptr_plus_8 };
        if val == 6 {
            unsafe {
                *(ptr_plus_8 as *mut u32) = 0;
            }
        }
    }
}

// ---- OnLoadStart Listener ----

/// OnLoadStart hook: modifies scene loading behavior.
/// No I/O in hook callbacks — must not block the target process.
struct OnLoadStartListener {
    scene_offsets: Vec<u32>,
}

impl OnLoadStartListener {
    fn read_scene_value(&self, rcx: usize) -> Option<i32> {
        if self.scene_offsets.len() < 6 {
            return None;
        }

        let mut addr = rcx;

        addr = unsafe { *((addr + self.scene_offsets[0] as usize) as *const usize) };
        if addr == 0 { return None; }
        addr = unsafe { *((addr + self.scene_offsets[1] as usize) as *const usize) };
        if addr == 0 { return None; }
        addr = unsafe { *((addr + self.scene_offsets[2] as usize) as *const usize) };
        if addr == 0 { return None; }
        addr = unsafe { *((addr + self.scene_offsets[3] as usize) as *const usize) };
        if addr == 0 { return None; }
        addr = unsafe { *((addr + self.scene_offsets[4] as usize) as *const usize) };
        if addr == 0 { return None; }
        addr += self.scene_offsets[5] as usize;

        Some(unsafe { *(addr as *const i32) })
    }

    fn should_patch_scene(scene: i32) -> bool {
        const ALLOWED: &[i32] = &[
            1005, 1007, 1008, 1027, 1035, 1053, 1074, 1145, 1178, 1256, 1260, 1302,
            1308,
        ];
        ALLOWED.contains(&scene)
    }

    fn patch_scene(&self, rcx: usize) {
        if self.scene_offsets.len() < 6 {
            return;
        }

        let mut addr = rcx;
        addr = unsafe { *((addr + self.scene_offsets[0] as usize) as *const usize) };
        if addr == 0 { return; }
        addr = unsafe { *((addr + self.scene_offsets[1] as usize) as *const usize) };
        if addr == 0 { return; }
        addr = unsafe { *((addr + self.scene_offsets[2] as usize) as *const usize) };
        if addr == 0 { return; }
        addr = unsafe { *((addr + self.scene_offsets[3] as usize) as *const usize) };
        if addr == 0 { return; }
        addr = unsafe { *((addr + self.scene_offsets[4] as usize) as *const usize) };
        if addr == 0 { return; }
        addr += self.scene_offsets[5] as usize;

        unsafe {
            *(addr as *mut i32) = 1101;
        }
    }
}

impl InvocationListener for OnLoadStartListener {
    fn on_enter(&mut self, context: InvocationContext) {
        let rcx = context.arg(0);
        let rdx = context.arg(1);

        // Write dl to 0x1: ensure rdx & 0xff == 1
        if (rdx & 0xff) != 1 {
            let new_rdx = (rdx & !0xff) | 0x1;
            context.set_arg(1, new_rdx);
        }

        if let Some(scene) = self.read_scene_value(rcx) {
            if Self::should_patch_scene(scene) {
                self.patch_scene(rcx);
            }
        }
    }

    fn on_leave(&mut self, _context: InvocationContext) {
        // do nothing
    }
}

// ---- HookSet: holds handles for cleanup ----

pub struct HookSet {
    #[allow(dead_code)]
    gum: Gum,
    interceptor: Interceptor,
    cdp_handle: Option<Listener>,
    load_handle: Option<Listener>,
}

impl Drop for HookSet {
    fn drop(&mut self) {
        // Detach before Listener handles auto-unref on drop
        if let Some(h) = self.cdp_handle.take() {
            self.interceptor.detach(h);
        }
        if let Some(h) = self.load_handle.take() {
            self.interceptor.detach(h);
        }
    }
}

/// Install all hooks on the target module.
///
/// Listener implementations are heap-allocated and leaked.
/// They live until the DLL is unloaded (FreeLibrary).
/// This is safe because the listeners don't hold external resources
/// (IpcClient is just a HANDLE copy).
pub fn install_hooks(
    config: &AgentConfig,
    ipc: &IpcClient,
) -> Result<HookSet, Box<dyn std::error::Error>> {
    let gum = Gum::obtain();
    let process = Process::obtain(&gum);

    let module = process
        .find_module_by_name(&config.target_module)
        .ok_or_else(|| format!("target module '{}' not found", config.target_module))?;
    let base = module.range().base_address();
    let base_usize = base.0 as usize;

    ipc.try_send_log(&format!(
        "[agent] target module: {} @ base {:#x}",
        config.target_module, base_usize
    ));

    let mut interceptor = Interceptor::obtain(&gum);

    // ---- CDPFilter hook ----
    let cdp_addr =
        NativePointer((base_usize + config.cdp_filter_hook_offset) as *mut std::ffi::c_void);
    ipc.try_send_log(&format!(
        "[agent] attaching CDPFilter hook at {:#x}",
        cdp_addr.0 as usize
    ));

    let cdp_listener_impl = Box::leak(Box::new(CdpFilterListener));
    let cdp_handle = Some(
        interceptor
            .attach(cdp_addr, cdp_listener_impl)
            .map_err(|e| format!("CDPFilter attach failed: {:?}", e))?,
    );

    // ---- OnLoadStart hook ----
    let load_addr =
        NativePointer((base_usize + config.load_start_hook_offset) as *mut std::ffi::c_void);
    ipc.try_send_log(&format!(
        "[agent] attaching OnLoadStart hook at {:#x}",
        load_addr.0 as usize
    ));

    let load_listener_impl = Box::leak(Box::new(OnLoadStartListener {
        scene_offsets: config.scene_offsets.clone(),
    }));
    let load_handle = Some(
        interceptor
            .attach(load_addr, load_listener_impl)
            .map_err(|e| format!("OnLoadStart attach failed: {:?}", e))?,
    );

    ipc.try_send_log("[agent] all hooks installed successfully");

    Ok(HookSet {
        gum,
        interceptor,
        cdp_handle,
        load_handle,
    })
}
