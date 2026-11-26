//! frida-gum Hook implementations migrated from hook.js.
//!
//! Uses the `InvocationListener` trait-based API from frida-gum 0.17.
//!
//! Hooks installed:
//! 1. CDPFilter hook — either replaced with CastToJson (PR #262) when
//!    `cast_to_json_hook_offset` is configured, or the legacy onLeave patch
//!    (retval+8 == 6 → 0).
//! 2. OnLoadStart hook — patches scene → 1101, and on later flue builds
//!    (MiniAppConfigStructOffsets) also rewrites the WebSocket back-connection
//!    URL and enables remote debug mode, mirroring hook.js handleOnLoadStart.

use frida_gum::interceptor::{Interceptor, InvocationContext, InvocationListener, Listener};
use frida_gum::{Gum, NativePointer, Process};
use serde::Deserialize;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use windows::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ,
    PAGE_EXECUTE_READWRITE, PAGE_EXECUTE_WRITECOPY, PAGE_GUARD, PAGE_READONLY,
    PAGE_READWRITE, PAGE_WRITECOPY,
};

use crate::ipc::IpcClient;

// ---- Patch counters (observability without doing I/O in hooks) ----

static SCENE_PATCHED: AtomicU64 = AtomicU64::new(0);
static WS_PATCHED: AtomicU64 = AtomicU64::new(0);
static MODE_PATCHED: AtomicU64 = AtomicU64::new(0);

/// Snapshot of how many times each patch fired. Reported by the agent's
/// event loop, so hook callbacks never touch the IPC pipe.
pub fn patch_counters() -> (u64, u64, u64) {
    (
        SCENE_PATCHED.load(Ordering::Relaxed),
        WS_PATCHED.load(Ordering::Relaxed),
        MODE_PATCHED.load(Ordering::Relaxed),
    )
}

// ---- Memory probing ----
//
// The JS version runs inside a script VM where a bad pointer dereference
// throws a catchable exception. Native dereferences would instead raise an
// access violation and kill WMPF, so every raw access is guarded by a
// VirtualQuery-based permission probe first.

const READABLE_PROTECT: u32 = PAGE_READONLY.0
    | PAGE_READWRITE.0
    | PAGE_WRITECOPY.0
    | PAGE_EXECUTE_READ.0
    | PAGE_EXECUTE_READWRITE.0
    | PAGE_EXECUTE_WRITECOPY.0;
const WRITABLE_PROTECT: u32 = PAGE_READWRITE.0
    | PAGE_WRITECOPY.0
    | PAGE_EXECUTE_READWRITE.0
    | PAGE_EXECUTE_WRITECOPY.0;

fn check_range(addr: usize, size: usize, want_write: bool) -> bool {
    if addr == 0 {
        return false;
    }
    if size == 0 {
        return true;
    }

    let mut remaining = size;
    let mut cur = addr;
    while remaining > 0 {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let queried = unsafe {
            VirtualQuery(
                Some(cur as *const std::ffi::c_void),
                &mut mbi,
                std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
            )
        };
        if queried == 0 || mbi.State != MEM_COMMIT {
            return false;
        }
        // A guard page faults on access even though it looks committed.
        if mbi.Protect.0 & PAGE_GUARD.0 != 0 {
            return false;
        }
        let allowed = if want_write {
            WRITABLE_PROTECT
        } else {
            READABLE_PROTECT
        };
        if mbi.Protect.0 & allowed == 0 {
            return false;
        }

        let region_end = (mbi.BaseAddress as usize).saturating_add(mbi.RegionSize);
        if region_end <= cur {
            return false;
        }
        let available = region_end - cur;
        if available >= remaining {
            return true;
        }
        remaining -= available;
        cur = region_end;
    }
    true
}

fn is_readable(addr: usize, size: usize) -> bool {
    check_range(addr, size, false)
}

fn is_writable(addr: usize, size: usize) -> bool {
    check_range(addr, size, true)
}

// ---- Shared memory config ----

#[derive(Debug, Deserialize, Clone)]
pub struct MiniAppConfigStructOffsets {
    #[serde(rename = "launch_config_offsets")]
    pub launch_config_offsets: Vec<u32>,
    #[serde(rename = "remote_debug_config_offsets")]
    pub remote_debug_config_offsets: Vec<u32>,
    #[serde(rename = "scene_offset")]
    pub scene_offset: u32,
    #[serde(rename = "websocket_url_string_offset")]
    pub websocket_url_string_offset: u32,
    #[serde(rename = "remote_debug_mode_offset")]
    pub remote_debug_mode_offset: u32,
}

#[derive(Debug, Deserialize, Clone)]
pub struct AgentConfig {
    pub pipe_name: String,
    pub target_module: String,
    pub cdp_filter_hook_offset: usize,
    pub load_start_hook_offset: usize,
    #[serde(default)]
    pub cast_to_json_hook_offset: Option<usize>,
    /// legacy scene config (older WMPF builds): 6 offsets
    #[serde(default)]
    pub scene_offsets: Option<Vec<u32>>,
    /// later flue builds (win32)
    #[serde(default)]
    pub mini_app_config_struct_offsets: Option<MiniAppConfigStructOffsets>,
}

// ---- CastToJson replacement (PR #262) ----

static CAST_TO_JSON_ADDR: AtomicUsize = AtomicUsize::new(0);

/// Replacement for the CDPFilter function when CastToJsonHookOffset is available.
/// Mirrors hook.js: callback(thiz, jsonOut, cborInput) → castToJson(jsonOut, cborInput) → jsonOut.
unsafe extern "system" fn cast_to_json_replacement(
    _thiz: usize,
    json_out: usize,
    cbor_input: usize,
) -> usize {
    let addr = CAST_TO_JSON_ADDR.load(Ordering::Relaxed);
    if addr != 0 {
        let cast_fn: unsafe extern "system" fn(usize, usize) -> usize =
            std::mem::transmute(addr);
        cast_fn(json_out, cbor_input);
    }
    json_out
}

// ---- CDPFilter Listener (legacy flue fallback) ----

/// Legacy CDPFilter hook: on leave, dereference the return value pointer and
/// patch +8 field from 6 → 0. Mirrors hook.js patchCDPFilter legacy path.
struct CdpFilterListener;

impl InvocationListener for CdpFilterListener {
    fn on_enter(&mut self, _context: InvocationContext) {}

    fn on_leave(&mut self, context: InvocationContext) {
        // On Windows, retval register holds a pointer; JS does retval_.readPointer().
        let retval = context.return_value();
        if !is_readable(retval, std::mem::size_of::<usize>()) {
            return;
        }

        let result_ptr = unsafe { *(retval as *const usize) };
        let field = result_ptr.wrapping_add(8);
        if !is_readable(field, std::mem::size_of::<u32>()) {
            return;
        }

        let val = unsafe { *(field as *const u32) };
        if val == 6 && is_writable(field, std::mem::size_of::<u32>()) {
            unsafe {
                *(field as *mut u32) = 0;
            }
        }
    }
}

// ---- OnLoadStart Listener ----

/// Resolved config struct pointers for the current OnLoadStart invocation.
struct LoadStartPointers {
    miniapp_launch_config_ptr: usize,
    remote_debug_config_ptr: usize,
    miniapp_scene_ptr: usize,
}

/// OnLoadStart hook: modifies scene loading behavior.
/// No I/O in hook callbacks — must not block the target process.
struct OnLoadStartListener {
    /// legacy scene config (6 offsets)
    scene_offsets: Option<Vec<u32>>,
    /// later flue builds
    mini_config: Option<MiniAppConfigStructOffsets>,
}

impl OnLoadStartListener {
    /// Resolve launch/remote-debug/scene pointers, mirroring hook.js
    /// handleOnLoadStart pointer chains.
    fn resolve_pointers(&self, a1: usize) -> Option<LoadStartPointers> {
        /// Guarded pointer read: returns None for null or unreadable memory.
        fn read_ptr(addr: usize) -> Option<usize> {
            if !is_readable(addr, std::mem::size_of::<usize>()) {
                return None;
            }
            let value = unsafe { *(addr as *const usize) };
            if value == 0 {
                None
            } else {
                Some(value)
            }
        }

        // hook.js gives SceneOffsets priority when present (legacy builds):
        //   const structOffsets = MiniAppConfigStructOffsets ?? SceneOffsets;
        //   if (config.SceneOffsets) { legacy chain } else { modern chain }
        if let Some(so) = &self.scene_offsets {
            if so.len() < 6 {
                return None;
            }
            let launch = read_ptr(read_ptr(a1 + so[0] as usize)? + so[1] as usize)?;
            let launch = read_ptr(launch + so[2] as usize)?;
            let remote_debug = read_ptr(read_ptr(launch + so[3] as usize)? + so[4] as usize)?;
            return Some(LoadStartPointers {
                miniapp_launch_config_ptr: launch,
                remote_debug_config_ptr: remote_debug,
                miniapp_scene_ptr: remote_debug + so[5] as usize,
            });
        }

        // later wmpf builds (win32)
        let mc = self.mini_config.as_ref()?;
        let lc = &mc.launch_config_offsets;
        let rd = &mc.remote_debug_config_offsets;
        if lc.len() < 3 || rd.len() < 2 {
            return None;
        }
        let launch = read_ptr(read_ptr(a1 + lc[0] as usize)? + lc[1] as usize)?;
        let launch = read_ptr(launch + lc[2] as usize)?;
        let remote_debug = read_ptr(read_ptr(launch + rd[0] as usize)? + rd[1] as usize)?;
        Some(LoadStartPointers {
            miniapp_launch_config_ptr: launch,
            remote_debug_config_ptr: remote_debug,
            miniapp_scene_ptr: remote_debug + mc.scene_offset as usize,
        })
    }

    fn should_patch_scene(scene: i32) -> bool {
        // 1000: from issue #83 <-- will crash the process
        // 1007: from issue #80
        // 1008: from issue #53
        // 1011: scan QR code
        // 1012: recognize QR code from long-pressed image (issue #128)
        // 1027: from issue #78
        // 1035: from issue #78
        // 1037: opened from another mini program
        // 1053: from issue #25
        // 1074: from issue #32
        // 1145: from search
        // 1178: from phone (issue #117)
        // 1256: from recent
        // 1260: from frequently used
        // 1302: from services
        // 1308: minigame?
        const ALLOWED: &[i32] = &[
            1005, 1007, 1008, 1011, 1012, 1027, 1035, 1037, 1053, 1074, 1145, 1178,
            1256, 1260, 1302, 1308,
        ];
        ALLOWED.contains(&scene)
    }

    /// Write the websocket back-connection URL into the launch config's
    /// SSO string (short inline representation ≤ 23 bytes, or long heap
    /// representation { data pointer, length, capacity | high bit }).
    /// Mirrors hook.js "setup the websocket back connection URL".
    fn patch_websocket_url(&self, launch_ptr: usize, url_offset: u32) {
        const WEBSOCKET_URL: &str = "ws://localhost:9421";
        debug_assert!(WEBSOCKET_URL.len() <= 23);

        let string_ptr = launch_ptr + url_offset as usize;
        // The SSO header spans 24 bytes (23 inline + length byte).
        if !is_readable(string_ptr, 24) {
            return;
        }
        let marker = unsafe { *((string_ptr + 23) as *const i8) };
        if marker < 0 {
            // long representation: { data pointer, length, capacity | high bit }
            if !is_readable(string_ptr, std::mem::size_of::<usize>()) {
                return;
            }
            let data_ptr = unsafe { *(string_ptr as *const usize) };
            // Needs room for the URL + NUL terminator (writeUtf8String semantics).
            if data_ptr == 0 || !is_writable(data_ptr, WEBSOCKET_URL.len() + 1) {
                return;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    WEBSOCKET_URL.as_ptr(),
                    data_ptr as *mut u8,
                    WEBSOCKET_URL.len(),
                );
                *(data_ptr as *mut u8).add(WEBSOCKET_URL.len()) = 0;
            }
            if is_writable(string_ptr + 8, std::mem::size_of::<u64>()) {
                unsafe {
                    *((string_ptr + 8) as *mut u64) = WEBSOCKET_URL.len() as u64;
                }
            }
        } else {
            // short representation: 23 inline bytes followed by a one-byte length
            if !is_writable(string_ptr, 24) {
                return;
            }
            unsafe {
                std::ptr::copy_nonoverlapping(
                    WEBSOCKET_URL.as_ptr(),
                    string_ptr as *mut u8,
                    WEBSOCKET_URL.len(),
                );
                std::ptr::write_bytes(
                    (string_ptr + WEBSOCKET_URL.len()) as *mut u8,
                    0,
                    23 - WEBSOCKET_URL.len(),
                );
                *((string_ptr + 23) as *mut u8) = WEBSOCKET_URL.len() as u8;
            }
        }
    }

    fn patch_scene(&self, a1: usize) {
        let Some(ptrs) = self.resolve_pointers(a1) else {
            return;
        };

        if !is_readable(ptrs.miniapp_scene_ptr, std::mem::size_of::<i32>()) {
            return;
        }
        let scene = unsafe { *(ptrs.miniapp_scene_ptr as *const i32) };
        if !Self::should_patch_scene(scene) {
            return;
        }

        if !is_writable(ptrs.miniapp_scene_ptr, std::mem::size_of::<i32>()) {
            return;
        }
        unsafe {
            *(ptrs.miniapp_scene_ptr as *mut i32) = 1101;
        }
        SCENE_PATCHED.fetch_add(1, Ordering::Relaxed);

        // legacy path, we are done here (mirrors `if (config.SceneOffsets) return;`)
        if self.scene_offsets.is_some() {
            return;
        }

        let Some(mc) = self.mini_config.as_ref() else {
            return;
        };

        // setup the websocket back connection URL for new flue builds
        self.patch_websocket_url(
            ptrs.miniapp_launch_config_ptr,
            mc.websocket_url_string_offset,
        );
        WS_PATCHED.fetch_add(1, Ordering::Relaxed);

        // enable remote debug mode
        let remote_debug_mode_ptr =
            ptrs.remote_debug_config_ptr + mc.remote_debug_mode_offset as usize;
        if is_writable(remote_debug_mode_ptr, std::mem::size_of::<i32>()) {
            unsafe {
                *(remote_debug_mode_ptr as *mut i32) = 1;
            }
            MODE_PATCHED.fetch_add(1, Ordering::Relaxed);
        }
    }
}

impl InvocationListener for OnLoadStartListener {
    fn on_enter(&mut self, context: InvocationContext) {
        let rcx = context.arg(0);
        let rdx = context.arg(1);

        // Write debug_flag to 0x1: ensure rdx & 0xff == 1
        if (rdx & 0xff) != 1 {
            let new_rdx = (rdx & !0xff) | 0x1;
            context.set_arg(1, new_rdx);
        }

        self.patch_scene(rcx);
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
    /// Target address replaced via Interceptor::replace (CastToJson path),
    /// reverted on drop instead of detach.
    cdp_replace_target: Option<NativePointer>,
    load_handle: Option<Listener>,
}

impl Drop for HookSet {
    fn drop(&mut self) {
        if let Some(h) = self.cdp_handle.take() {
            self.interceptor.detach(h);
        }
        if let Some(target) = self.cdp_replace_target.take() {
            self.interceptor.revert(target);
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

    // ---- OnLoadStart hook (installed first, matching hook.js's main()) ----
    let load_addr =
        NativePointer((base_usize + config.load_start_hook_offset) as *mut std::ffi::c_void);
    ipc.try_send_log(&format!(
        "[agent] attaching OnLoadStart hook at {:#x}",
        load_addr.0 as usize
    ));

    let load_listener_impl = Box::leak(Box::new(OnLoadStartListener {
        scene_offsets: config.scene_offsets.clone(),
        mini_config: config.mini_app_config_struct_offsets.clone(),
    }));
    let load_handle = interceptor
        .attach(load_addr, load_listener_impl)
        .map_err(|e| format!("OnLoadStart attach failed: {:?}", e))?;

    // ---- CDPFilter hook ----
    let cdp_addr =
        NativePointer((base_usize + config.cdp_filter_hook_offset) as *mut std::ffi::c_void);
    ipc.try_send_log(&format!(
        "[agent] attaching CDPFilter hook at {:#x}",
        cdp_addr.0 as usize
    ));

    let mut cdp_handle: Option<Listener> = None;
    let mut cdp_replace_target: Option<NativePointer> = None;
    let cdp_result = if let Some(cast_offset) = config.cast_to_json_hook_offset {
        // CastToJson replacement (credit: @Redbeanw44602, pr #262)
        let cast_addr = base_usize + cast_offset;
        CAST_TO_JSON_ADDR.store(cast_addr, Ordering::Relaxed);
        let replacement = NativePointer(cast_to_json_replacement as *mut std::ffi::c_void);
        interceptor
            .replace(cdp_addr, replacement, NativePointer(std::ptr::null_mut()))
            .map(|_| {
                cdp_replace_target = Some(cdp_addr);
                ipc.try_send_log(&format!(
                    "[agent] CDPFilter replaced with CastToJson at {:#x}",
                    cast_addr
                ));
            })
            .map_err(|e| format!("CDPFilter CastToJson replace failed: {:?}", e))
    } else {
        // legacy flue fallback
        let cdp_listener_impl = Box::leak(Box::new(CdpFilterListener));
        interceptor
            .attach(cdp_addr, cdp_listener_impl)
            .map(|h| cdp_handle = Some(h))
            .map_err(|e| format!("CDPFilter attach failed: {:?}", e))
    };

    if let Err(e) = cdp_result {
        // Don't leave a half-installed hook set behind; detach and fail.
        interceptor.detach(load_handle);
        return Err(e.into());
    }

    ipc.try_send_log("[agent] all hooks installed successfully");

    Ok(HookSet {
        gum,
        interceptor,
        cdp_handle,
        cdp_replace_target,
        load_handle: Some(load_handle),
    })
}
