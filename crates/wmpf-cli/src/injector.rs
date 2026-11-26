//! DLL Injector: injects wmpf_agent.dll into the target WMPF process.
//!
//! Flow:
//! 1. OpenProcess
//! 2. VirtualAllocEx for DLL path + shared config
//! 3. WriteProcessMemory
//! 4. CreateRemoteThread(LoadLibraryW) → DllMain
//! 5. GetProcAddress(agent_init)
//! 6. CreateRemoteThread(agent_init, shared_config_ptr)
//!
//! Cleanup (shutdown):
//! 1. IPC send shutdown → wait ack
//! 2. WaitForSingleObject(agent_init_thread, timeout)
//! 3. CreateRemoteThread(FreeLibrary)
//! 4. VirtualFreeEx
//! 5. CloseHandle

use anyhow::{Context, Result};
use std::ffi::{c_void, CString};
use windows::core::{s, w, HSTRING, PCSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, GetExitCodeThread, OpenProcess, WaitForSingleObject,
    PROCESS_ALL_ACCESS,
};

/// Result of a DLL injection into the target process.
pub struct Injection {
    /// Handle to the target process
    pub process_handle: HANDLE,
    /// Handle to the agent_init remote thread
    pub agent_thread: HANDLE,
    /// Base address of the loaded wmpf_agent.dll in the target
    pub dll_module: HMODULE,
    /// Remote memory for the DLL path string
    pub remote_dll_path: *mut c_void,
    /// Remote memory for the shared config buffer
    pub remote_config: *mut c_void,
}

/// Parse a hex offset string like "0x25B52C0" into usize.
fn parse_hex_offset(s: &str) -> Result<usize> {
    usize::from_str_radix(s.trim_start_matches("0x").trim_start_matches("0X"), 16)
        .with_context(|| format!("invalid hex offset: {}", s))
}

/// Build the shared config JSON string from hook config.
pub fn build_config_json(
    pipe_name: &str,
    target_module: &str,
    config: &wmpf_hook::process::AddressConfig,
) -> Result<String> {
    let cdp_filter_hook_offset = parse_hex_offset(&config.cdp_filter_hook_offset)?;
    let load_start_hook_offset = parse_hex_offset(&config.load_start_hook_offset)?;
    let cast_to_json_hook_offset = config
        .cast_to_json_hook_offset
        .as_deref()
        .map(parse_hex_offset)
        .transpose()?;

    let scene_offsets = config.scene_offsets.clone().unwrap_or_default();
    let mini_app_config_struct_offsets =
        config.mini_app_config_struct_offsets.as_ref().map(|m| {
            serde_json::json!({
                "launch_config_offsets": m.launch_config_offsets,
                "remote_debug_config_offsets": m.remote_debug_config_offsets,
                "scene_offset": m.scene_offset,
                "websocket_url_string_offset": m.websocket_url_string_offset,
                "remote_debug_mode_offset": m.remote_debug_mode_offset,
            })
        });

    let json = serde_json::json!({
        "pipe_name": pipe_name,
        "target_module": target_module,
        "cdp_filter_hook_offset": cdp_filter_hook_offset,
        "load_start_hook_offset": load_start_hook_offset,
        "cast_to_json_hook_offset": cast_to_json_hook_offset,
        "scene_offsets": scene_offsets,
        "mini_app_config_struct_offsets": mini_app_config_struct_offsets,
    });
    Ok(json.to_string())
}

/// Inject wmpf_agent.dll into the target process and start agent_init.
///
/// # Safety
/// This function manipulates remote process memory and creates remote threads.
/// The caller must ensure:
/// - `pid` is a valid, running process
/// - `dll_path` points to a valid wmpf_agent.dll
/// - The target process architecture matches the DLL (both x64)
pub unsafe fn inject(
    pid: u32,
    dll_path: &str,
    config_json: &str,
) -> Result<Injection> {
    // 1. Open target process with full access
    let h_process = OpenProcess(PROCESS_ALL_ACCESS, false, pid)
        .context("OpenProcess failed")?;

    // 2-3. Allocate and write DLL path
    let dll_path_bytes: Vec<u8> = dll_path
        .encode_utf16()
        .flat_map(|c| c.to_le_bytes())
        .chain([0u8, 0u8]) // null terminator for wide string
        .collect();
    let dll_path_size = dll_path_bytes.len();

    let remote_dll_path = VirtualAllocEx(
        h_process,
        None,
        dll_path_size,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_READWRITE,
    );
    if remote_dll_path.is_null() {
        let _ = CloseHandle(h_process);
        anyhow::bail!("VirtualAllocEx for DLL path failed");
    }

    let mut bytes_written = 0usize;
    // WriteProcessMemory takes *const c_void, Option<&[u8]> is not the right type
    windows::Win32::System::Diagnostics::Debug::WriteProcessMemory(
        h_process,
        remote_dll_path,
        dll_path_bytes.as_ptr() as *const c_void,
        dll_path_size,
        Some(&mut bytes_written),
    )
    .context("WriteProcessMemory for DLL path failed")?;

    // 2-3. Allocate and write shared config
    // Layout: [4 bytes LE: json_len (u32)] [json_bytes]
    let json_bytes = config_json.as_bytes();
    let config_total_size = 4 + json_bytes.len();
    let mut config_buffer = Vec::with_capacity(config_total_size);
    config_buffer.extend_from_slice(&(json_bytes.len() as u32).to_le_bytes());
    config_buffer.extend_from_slice(json_bytes);

    let remote_config = VirtualAllocEx(
        h_process,
        None,
        config_total_size,
        MEM_COMMIT | MEM_RESERVE,
        PAGE_READWRITE,
    );
    if remote_config.is_null() {
        let _ = VirtualFreeEx(h_process, remote_dll_path, 0, MEM_RELEASE);
        let _ = CloseHandle(h_process);
        anyhow::bail!("VirtualAllocEx for config failed");
    }

    windows::Win32::System::Diagnostics::Debug::WriteProcessMemory(
        h_process,
        remote_config,
        config_buffer.as_ptr() as *const c_void,
        config_total_size,
        Some(&mut bytes_written),
    )
    .context("WriteProcessMemory for config failed")?;

    // 4. Get LoadLibraryW address (we wrote a wide string path)
    let kernel32 = GetModuleHandleW(w!("kernel32.dll"))
        .context("GetModuleHandleW kernel32.dll failed")?;
    let load_library_w_addr = GetProcAddress(kernel32, s!("LoadLibraryW"))
        .context("GetProcAddress LoadLibraryW failed")?;

    // Create remote thread to call LoadLibraryW(wide_dll_path)
    let load_thread = CreateRemoteThread(
        h_process,
        None,
        0,
        Some(std::mem::transmute(load_library_w_addr)),
        Some(remote_dll_path as *const c_void as _),
        0,
        None,
    )
    .context("CreateRemoteThread LoadLibraryW failed")?;

    // Wait for LoadLibrary to complete
    WaitForSingleObject(load_thread, 10000);
    let _ = CloseHandle(load_thread);

    // Get the loaded DLL's module handle
    // We need to find the HMODULE of our DLL in the remote process.
    // Use EnumProcessModulesEx approach via the helper.
    let dll_module = get_remote_module_handle(h_process, "wmpf_agent.dll")
        .context("failed to find wmpf_agent.dll in target process")?;

    // 5. Get agent_init export address
    // We need the address in the remote process. Since ASLR may differ,
    // we compute: remote_base + (local_agent_init - local_base)
    let agent_init_rva = get_local_export_rva(dll_path, "agent_init")
        .context("failed to find local agent_init offset")?;

    // The remote HMODULE returned by EnumProcessModules is the module base.
    let remote_base = dll_module.0 as usize;
    let remote_agent_init_addr = remote_base + agent_init_rva;

    // 6. Create remote thread to call agent_init(remote_config)
    let agent_thread = CreateRemoteThread(
        h_process,
        None,
        0,
        Some(std::mem::transmute::<
            usize,
            unsafe extern "system" fn(*mut c_void) -> u32,
        >(remote_agent_init_addr)),
        Some(remote_config as *const c_void as _),
        0,
        None,
    )
    .context("CreateRemoteThread agent_init failed")?;

    Ok(Injection {
        process_handle: h_process,
        agent_thread,
        dll_module,
        remote_dll_path,
        remote_config,
    })
}

/// Unload the DLL and clean up remote memory.
///
/// # Safety
/// The injection must be valid and the target process must still exist.
pub unsafe fn unload(injection: &Injection) -> Result<()> {
    // 1. Wait for agent_init thread to exit (up to 5 seconds)
    let mut exit_code = 0u32;
    let wait_result = WaitForSingleObject(injection.agent_thread, 5000);
    if wait_result.0 == 0 {
        let _ = GetExitCodeThread(injection.agent_thread, &mut exit_code);
    }

    // 2. Remote call FreeLibrary to unload our DLL
    let kernel32 = GetModuleHandleW(w!("kernel32.dll"))?;
    let free_library_addr = GetProcAddress(kernel32, s!("FreeLibrary"))
        .context("GetProcAddress FreeLibrary failed")?;

    let free_thread = CreateRemoteThread(
        injection.process_handle,
        None,
        0,
        Some(std::mem::transmute(free_library_addr)),
        Some(injection.dll_module.0 as usize as *const c_void as _),
        0,
        None,
    )
    .context("CreateRemoteThread FreeLibrary failed")?;

    WaitForSingleObject(free_thread, 5000);
    let _ = CloseHandle(free_thread);

    // 3. Free remote memory
    let _ = VirtualFreeEx(
        injection.process_handle,
        injection.remote_dll_path,
        0,
        MEM_RELEASE,
    );
    let _ = VirtualFreeEx(
        injection.process_handle,
        injection.remote_config,
        0,
        MEM_RELEASE,
    );

    Ok(())
}

impl Drop for Injection {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.process_handle);
            let _ = CloseHandle(self.agent_thread);
        }
    }
}

// ---- Helpers ----

/// Get the remote module HANDLE (HMODULE) for a loaded DLL.
/// For an in-memory module the HMODULE value is also the module base address.
unsafe fn get_remote_module_handle(
    h_process: HANDLE,
    module_name: &str,
) -> Result<HMODULE> {
    use windows::Win32::System::ProcessStatus::{
        EnumProcessModulesEx, GetModuleBaseNameW, LIST_MODULES_ALL,
    };

    let mut modules = vec![HMODULE::default(); 512];
    let mut needed: u32 = 0;
    EnumProcessModulesEx(
        h_process,
        modules.as_mut_ptr(),
        (modules.len() * std::mem::size_of::<HMODULE>()) as u32,
        &mut needed,
        LIST_MODULES_ALL,
    )?;

    let module_count = needed as usize / std::mem::size_of::<HMODULE>();
    for i in 0..module_count {
        let hm = modules[i];
        let mut name_buf = vec![0u16; 260];
        let len = GetModuleBaseNameW(h_process, hm, &mut name_buf) as usize;
        if len > 0 {
            let name = String::from_utf16_lossy(&name_buf[..len]);
            if name.eq_ignore_ascii_case(module_name) {
                return Ok(hm);
            }
        }
    }
    anyhow::bail!("module handle '{}' not found in remote process", module_name)
}

/// Resolve a local export's RVA by temporarily loading the module.
///
/// The module is freed again before returning so we neither leak a module
/// reference nor keep the DLL file locked after injection.
unsafe fn get_local_export_rva(module_path: &str, function_name: &str) -> Result<usize> {
    let wide_path: HSTRING = module_path.into();
    let local_module = LoadLibraryW(&wide_path).context(format!(
        "LoadLibraryW '{}' failed. Ensure the DLL exists and its dependencies are met.",
        module_path
    ))?;

    let module_base = local_module.0 as usize;
    let c_name = CString::new(function_name).unwrap();
    let export = GetProcAddress(local_module, PCSTR::from_raw(c_name.as_ptr() as *const u8))
        .context(format!("GetProcAddress {} in {} failed", function_name, module_path))?;
    let export_addr = export as usize;

    let rva = export_addr
        .checked_sub(module_base)
        .context("export address is before module base")?;

    let _ = windows::Win32::Foundation::FreeLibrary(local_module);
    Ok(rva)
}
