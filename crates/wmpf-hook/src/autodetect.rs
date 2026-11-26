//! Auto-detect hook offsets from the target module's mapped image.
//!
//! Port of frida/autodetect/win32.js — runs out-of-process, reading the
//! remote module memory via ReadProcessMemory (all inputs are static image
//! data, so no runtime state is needed).
//!
//! Pipeline (mirrors the JS version):
//! 1. Parse PE sections of the remote module.
//! 2. Load function boundaries from `.pdata` (RUNTIME_FUNCTION records).
//! 3. Scan non-code sections for anchor strings (exact & containing ranges).
//! 4. Scan executable sections for RIP-relative LEA xrefs → owning functions.
//! 5. Intersect xref sets → unique candidates for OnLoadStart / SendToClientFilter /
//!    CastToJson / DevToolsWebSocketServer::Start.
//! 6. Disassemble and recover pointer chains / field offsets via backward
//!    register provenance analysis (iced-x86).
//! 7. Emit a modern (MiniAppConfigStructOffsets + CastToJson) or legacy
//!    (SceneOffsets) address config.

use std::collections::{HashMap, HashSet};

use anyhow::{bail, Context, Result};
use iced_x86::{
    Decoder, DecoderOptions, Formatter, Instruction, Mnemonic, OpAccess, OpKind, Register,
};

use crate::process::{AddressConfig, MiniAppConfigStructOffsets};

// ---- Remote memory helpers ----

struct RemoteModule {
    handle: windows::Win32::Foundation::HANDLE,
    base: usize,
    size: u32,
}

impl RemoteModule {
    unsafe fn read(&self, offset: u32, buf: &mut [u8]) -> Result<()> {
        use windows::Win32::System::Diagnostics::Debug::ReadProcessMemory;

        if offset as usize + buf.len() > self.size as usize {
            bail!("read beyond module bounds: offset {} len {}", offset, buf.len());
        }
        let mut read = 0usize;
        ReadProcessMemory(
            self.handle,
            (self.base + offset as usize) as *const std::ffi::c_void,
            buf.as_mut_ptr() as *mut std::ffi::c_void,
            buf.len(),
            Some(&mut read),
        )
        .context("ReadProcessMemory failed")?;
        Ok(())
    }
}

// ---- PE parsing ----

#[derive(Debug, Clone)]
struct Section {
    name: String,
    va: u32,
    size: u32,
    characteristics: u32,
}

impl Section {
    fn is_executable(&self) -> bool {
        self.characteristics & 0x2000_0000 != 0 // IMAGE_SCN_MEM_EXECUTE
    }
}

fn debug_enabled() -> bool {
    std::env::var("WMPF_AUTODETECT_DEBUG").is_ok()
}

/// Debug logging gated behind the WMPF_AUTODETECT_DEBUG env var.
macro_rules! adbg {
    ($($t:tt)*) => {
        if debug_enabled() {
            eprintln!($($t)*)
        }
    };
}

fn parse_pe_sections(module: &RemoteModule) -> Result<Vec<Section>> {
    // DOS header: e_lfanew at 0x3C
    let mut dos = [0u8; 0x40];
    unsafe { module.read(0, &mut dos) }?;
    if &dos[0..2] != b"MZ" {
        bail!("not a PE image (missing MZ signature)");
    }
    let e_lfanew = u32::from_le_bytes([dos[0x3C], dos[0x3D], dos[0x3E], dos[0x3F]]) as usize;

    // NT headers: signature(4) + file header(20) + optional header
    let mut nt = [0u8; 24];
    unsafe { module.read(e_lfanew as u32, &mut nt) }?;
    if &nt[0..4] != b"PE\0\0" {
        bail!("not a PE image (missing PE signature)");
    }
    let number_of_sections = u16::from_le_bytes([nt[6], nt[7]]) as usize;
    let size_of_optional_header = u16::from_le_bytes([nt[20], nt[21]]) as usize;

    let section_table_offset = e_lfanew + 24 + size_of_optional_header;
    let mut sections = Vec::with_capacity(number_of_sections);
    for i in 0..number_of_sections {
        let off = section_table_offset + i * 40;
        let mut hdr = [0u8; 40];
        unsafe { module.read(off as u32, &mut hdr) }?;
        let name = String::from_utf8_lossy(&hdr[0..8])
            .trim_end_matches('\0')
            .to_string();
        let virtual_size = u32::from_le_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]);
        let virtual_address = u32::from_le_bytes([hdr[12], hdr[13], hdr[14], hdr[15]]);
        let characteristics = u32::from_le_bytes([hdr[36], hdr[37], hdr[38], hdr[39]]);
        sections.push(Section {
            name,
            va: virtual_address,
            size: virtual_size,
            characteristics,
        });
    }
    Ok(sections)
}

// ---- .pdata function boundaries ----

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Function {
    begin: u32,
    end: u32,
}

fn load_functions(module: &RemoteModule, sections: &[Section]) -> Result<Vec<Function>> {
    let pdata = sections
        .iter()
        .find(|s| s.name == ".pdata")
        .context(".pdata section not found in module")?;

    let mut bytes = vec![0u8; pdata.size as usize];
    unsafe { module.read(pdata.va, &mut bytes) }?;

    let mut by_start: HashMap<u32, u32> = HashMap::new();
    let mut offset = 0usize;
    while offset + 12 <= bytes.len() {
        let begin = u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
        let end = u32::from_le_bytes(bytes[offset + 4..offset + 8].try_into().unwrap());
        if begin != 0 && begin < end && end <= module.size {
            let prev = by_start.entry(begin).or_insert(end);
            if end > *prev {
                *prev = end;
            }
        }
        offset += 12;
    }

    let mut functions: Vec<Function> = by_start
        .into_iter()
        .map(|(begin, end)| Function { begin, end })
        .collect();
    functions.sort();
    if functions.is_empty() {
        bail!("no functions found in .pdata");
    }
    Ok(functions)
}

fn find_function(functions: &[Function], address: u32) -> Option<Function> {
    let mut low = 0i64;
    let mut high = functions.len() as i64 - 1;
    while low <= high {
        let middle = ((low + high) / 2) as usize;
        let candidate = functions[middle];
        if address < candidate.begin {
            high = middle as i64 - 1;
        } else if address >= candidate.end {
            low = middle as i64 + 1;
        } else {
            return Some(candidate);
        }
    }
    None
}

fn require_function(functions: &[Function], address: u32, name: &str) -> Result<Function> {
    find_function(functions, address)
        .with_context(|| format!("{}: function boundary not found for {:#x}", name, address))
}

// ---- String anchor scanning ----

#[derive(Debug, Clone)]
struct StrRange {
    start: u32,
    end: u32,
}

/// Find all occurrences of `value` in non-code sections.
/// Returns (section, match_offset) pairs.
fn find_string_matches(
    module: &RemoteModule,
    sections: &[Section],
    value: &str,
) -> Vec<(usize, u32)> {
    let needle = value.as_bytes();
    let mut matches = Vec::new();

    for (idx, section) in sections.iter().enumerate() {
        if section.name == ".text" || section.name == ".pdata" {
            continue;
        }
        if section.size == 0 {
            continue;
        }
        // A mapped PE may contain sections that are no longer readable.
        let mut bytes = vec![0u8; section.size as usize];
        if unsafe { module.read(section.va, &mut bytes) }.is_err() {
            continue;
        }
        let mut pos = 0usize;
        while pos + needle.len() <= bytes.len() {
            if &bytes[pos..pos + needle.len()] == needle {
                matches.push((idx, section.va + pos as u32));
                pos += needle.len();
            } else {
                pos += 1;
            }
        }
    }
    matches
}

/// Exact string ranges: {start = end = match_offset}.
fn exact_string_ranges(
    module: &RemoteModule,
    sections: &[Section],
    value: &str,
    required: bool,
) -> Result<Vec<StrRange>> {
    let matches = find_string_matches(module, sections, value);
    if required && matches.is_empty() {
        bail!("string not found: {}", value);
    }
    Ok(matches
        .into_iter()
        .map(|(_, off)| StrRange { start: off, end: off })
        .collect())
}

/// Compiler string pooling often makes a source path a suffix of a larger
/// NUL-terminated string. An LEA may target any address from the beginning of
/// that string through the searched fragment.
fn containing_string_ranges(
    module: &RemoteModule,
    sections: &[Section],
    value: &str,
    required: bool,
) -> Result<Vec<StrRange>> {
    let matches = find_string_matches(module, sections, value);
    if required && matches.is_empty() {
        bail!("string not found: {}", value);
    }
    let mut ranges = Vec::with_capacity(matches.len());
    for (idx, off) in matches {
        let section = &sections[idx];
        let needle_len = value.len() as u32;
        let mut start = off;
        let mut count = 0;
        while count < 4096 && start > section.va {
            let mut prev = [0u8; 1];
            if unsafe { module.read(start - 1, &mut prev) }.is_err() {
                break;
            }
            if prev[0] == 0 {
                break;
            }
            start -= 1;
            count += 1;
        }
        ranges.push(StrRange {
            start,
            end: off + needle_len - 1,
        });
    }
    Ok(ranges)
}

struct StringTargets {
    load_file: Vec<StrRange>,
    load_name: Vec<StrRange>,
    filter_name: Vec<StrRange>,
    filter_file: Vec<StrRange>,
    cast_name: Vec<StrRange>,
    cast_file: Vec<StrRange>,
    start_url: Vec<StrRange>,
    start_failure: Vec<StrRange>,
}

fn build_string_targets(module: &RemoteModule, sections: &[Section]) -> Result<StringTargets> {
    Ok(StringTargets {
        load_file: containing_string_ranges(module, sections, "applet_index_container.cc", true)?,
        load_name: containing_string_ranges(
            module,
            sections,
            "AppletIndexContainer::OnLoadStart(bool",
            true,
        )?,
        filter_name: exact_string_ranges(module, sections, "SendToClientFilter", true)?,
        filter_file: containing_string_ranges(
            module,
            sections,
            "devtools_message_filter_applet_webview.cc",
            false,
        )
        .unwrap_or_default(),
        cast_name: exact_string_ranges(module, sections, "CastToJson", false).unwrap_or_default(),
        cast_file: containing_string_ranges(
            module,
            sections,
            "devtools_message_filter.cc",
            false,
        )
        .unwrap_or_default(),
        start_url: exact_string_ranges(module, sections, " request.url=", false)
            .unwrap_or_default(),
        start_failure: exact_string_ranges(
            module,
            sections,
            "create webview devtools failed.",
            false,
        )
        .unwrap_or_default(),
    })
}

// ---- RIP-relative LEA xref scanning ----

fn target_matches(target: u32, ranges: &[StrRange]) -> bool {
    ranges
        .iter()
        .any(|r| target >= r.start && target <= r.end)
}

struct Xrefs {
    load_file: HashSet<u32>,
    load_name: HashSet<u32>,
    filter_name: HashSet<u32>,
    filter_file: HashSet<u32>,
    cast_name: HashSet<u32>,
    cast_file: HashSet<u32>,
    start_url: HashSet<u32>,
    start_failure: HashSet<u32>,
}

fn find_xref_functions(
    module: &RemoteModule,
    sections: &[Section],
    functions: &[Function],
    targets: &StringTargets,
) -> Result<Xrefs> {
    let mut xrefs = Xrefs {
        load_file: HashSet::new(),
        load_name: HashSet::new(),
        filter_name: HashSet::new(),
        filter_file: HashSet::new(),
        cast_name: HashSet::new(),
        cast_file: HashSet::new(),
        start_url: HashSet::new(),
        start_failure: HashSet::new(),
    };

    for section in sections.iter().filter(|s| s.is_executable()) {
        if section.size == 0 {
            continue;
        }
        let mut bytes = vec![0u8; section.size as usize];
        if unsafe { module.read(section.va, &mut bytes) }.is_err() {
            continue;
        }

        for i in 0..bytes.len() {
            // REX.W prefix (48/4c) followed by LEA opcode (8d)
            if !(bytes[i] == 0x48 || bytes[i] == 0x4c) || i + 1 >= bytes.len() {
                continue;
            }
            if bytes[i + 1] != 0x8d {
                continue;
            }
            // mod=00 and r/m=101 is the RIP-relative addressing form.
            if i + 7 > bytes.len() {
                continue;
            }
            if bytes[i + 2] & 0xc7 != 0x05 {
                continue;
            }
            let instruction_offset = section.va + i as u32;
            let disp = i32::from_le_bytes(
                bytes[i + 3..i + 7].try_into().unwrap(),
            );
            let target = (instruction_offset as i64 + 7 + disp as i64) as u32;
            let owner = match find_function(functions, instruction_offset) {
                Some(f) => f,
                None => continue,
            };
            if target_matches(target, &targets.load_file) {
                xrefs.load_file.insert(owner.begin);
            }
            if target_matches(target, &targets.load_name) {
                xrefs.load_name.insert(owner.begin);
            }
            if target_matches(target, &targets.filter_name) {
                xrefs.filter_name.insert(owner.begin);
            }
            if target_matches(target, &targets.filter_file) {
                xrefs.filter_file.insert(owner.begin);
            }
            if target_matches(target, &targets.cast_name) {
                xrefs.cast_name.insert(owner.begin);
            }
            if target_matches(target, &targets.cast_file) {
                xrefs.cast_file.insert(owner.begin);
            }
            if target_matches(target, &targets.start_url) {
                xrefs.start_url.insert(owner.begin);
            }
            if target_matches(target, &targets.start_failure) {
                xrefs.start_failure.insert(owner.begin);
            }
        }
    }
    Ok(xrefs)
}

fn intersect_sets(sets: &[&HashSet<u32>]) -> HashSet<u32> {
    if sets.is_empty() {
        return HashSet::new();
    }
    sets[0]
        .iter()
        .filter(|v| sets.iter().all(|s| s.contains(v)))
        .copied()
        .collect()
}

fn require_unique(name: &str, values: &HashSet<u32>) -> Result<u32> {
    let mut candidates: Vec<u32> = values.iter().copied().collect();
    candidates.sort();
    if candidates.len() != 1 {
        let hex: Vec<String> = candidates.iter().map(|v| format!("{:#x}", v)).collect();
        bail!(
            "{}: expected one function, found {}{}",
            name,
            candidates.len(),
            if candidates.is_empty() {
                String::new()
            } else {
                format!(" ({})", hex.join(", "))
            }
        );
    }
    Ok(candidates[0])
}

fn to_hex(value: u32) -> String {
    format!("{:#x}", value)
}

// ---- Disassembly & data-flow analysis ----

#[derive(Debug, Clone)]
struct MemOperand {
    base: Option<Register>,
    index: Option<Register>,
    disp: i64,
    size: u32,
}

#[derive(Debug, Clone)]
struct Instr {
    mnemonic: Mnemonic,
    op_kinds: [OpKind; 2],
    op_regs: [Register; 2],
    op_accesses: [OpAccess; 2],
    /// Per-operand immediate value (None if the operand is not immediate).
    op_imms: [Option<i64>; 2],
    /// The memory operand, if any (all instructions of interest have at most
    /// one memory operand).
    mem: Option<MemOperand>,
    near_branch: Option<u64>,
}

fn mem_operand(instr: &Instruction) -> Option<MemOperand> {
    if instr.op_count() == 0 {
        return None;
    }
    let has_mem = (0..instr.op_count())
        .any(|op| instr.op_kind(op) == OpKind::Memory);
    if !has_mem {
        return None;
    }
    Some(MemOperand {
        base: Some(instr.memory_base()).filter(|r| *r != Register::None && *r != Register::RIP),
        index: Some(instr.memory_index()).filter(|r| *r != Register::None),
        disp: instr.memory_displacement64() as i64,
        size: instr.memory_size().size() as u32,
    })
}

fn imm_value(instr: &Instruction, op: usize) -> Option<i64> {
    match instr.op_kind(op as u32) {
        OpKind::Immediate8
        | OpKind::Immediate8to16
        | OpKind::Immediate8to32
        | OpKind::Immediate8to64
        | OpKind::Immediate16
        | OpKind::Immediate32
        | OpKind::Immediate32to64
        | OpKind::Immediate64 => Some(instr.immediate(op as u32) as i64),
        _ => None,
    }
}

/// Canonicalize a register to its 64-bit general-purpose form. Returns None
/// for registers outside that family (segment/control/debug/vector/none).
fn canonical_register(r: Register) -> Option<Register> {
    let full = r.full_register();
    match full {
        Register::RAX
        | Register::RBX
        | Register::RCX
        | Register::RDX
        | Register::RSI
        | Register::RDI
        | Register::RBP
        | Register::RSP
        | Register::R8
        | Register::R9
        | Register::R10
        | Register::R11
        | Register::R12
        | Register::R13
        | Register::R14
        | Register::R15 => Some(full),
        _ => None,
    }
}

fn disassemble(module: &RemoteModule, entry: Function, maximum_size: u32) -> Result<Vec<Instr>> {
    let cap = (entry.end - entry.begin).min(maximum_size);
    let mut bytes = vec![0u8; cap as usize];
    unsafe { module.read(entry.begin, &mut bytes) }?;

    let ip_base = module.base + entry.begin as usize;
    let mut decoder = Decoder::with_ip(64, &bytes, ip_base as u64, DecoderOptions::NONE);
    let mut info_factory = iced_x86::InstructionInfoFactory::new();
    let debug_dump = debug_enabled();
    let mut formatter = if debug_dump {
        Some(iced_x86::IntelFormatter::new())
    } else {
        None
    };
    let mut instructions = Vec::new();
    let mut offset = 0u32;
    while decoder.can_decode() && offset < cap {
        let instr = decoder.decode();
        let len = instr.len() as u32;
        if len == 0 || offset + len > cap {
            break;
        }
        if let Some(fmt) = &mut formatter {
            let mut out = String::new();
            let _ = fmt.format(&instr, &mut out);
            adbg!("[autodetect] fn {:#x}+{:#x}: {}",
                entry.begin,
                offset,
                out
            );
        }
        let info = info_factory.info(&instr);
        instructions.push(Instr {
            mnemonic: instr.mnemonic(),
            op_kinds: [instr.op_kind(0), instr.op_kind(1)],
            op_regs: [instr.op_register(0), instr.op_register(1)],
            op_accesses: [info.op_access(0), info.op_access(1)],
            op_imms: [imm_value(&instr, 0), imm_value(&instr, 1)],
            mem: mem_operand(&instr),
            near_branch: {
                match instr.op_kind(0) {
                    OpKind::NearBranch16
                    | OpKind::NearBranch32
                    | OpKind::NearBranch64 => Some(instr.near_branch_target()),
                    _ => None,
                }
            },
        });
        offset += len;
    }
    Ok(instructions)
}

// ---- Register provenance expressions ----

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Expr {
    Arg(usize),
    Constant(i64),
    Load(Box<Expr>, i64),
    Add(Box<Expr>, i64),
}

impl Expr {
    fn key(&self) -> String {
        match self {
            Expr::Arg(i) => format!("arg{}", i),
            Expr::Constant(v) => format!("constant:{}", v),
            Expr::Load(base, off) => format!("load({}, {})", base.key(), off),
            Expr::Add(base, off) => format!("add({}, {})", base.key(), off),
        }
    }
}

fn arg_registers(r: Register) -> Option<usize> {
    match r {
        Register::RCX => Some(0),
        Register::RDX => Some(1),
        Register::R8 => Some(2),
        Register::R9 => Some(3),
        _ => None,
    }
}

fn is_volatile(r: Register) -> bool {
    matches!(
        r,
        Register::RAX | Register::RCX | Register::RDX | Register::R8
            | Register::R9 | Register::R10 | Register::R11
    )
}

/// Recover pointer provenance by walking backwards through register moves and
/// loads. It intentionally stops at calls for volatile registers and rejects
/// indexed addressing, so ambiguous data flow fails closed.
fn resolve_register(instructions: &[Instr], before_index: usize, requested: Register, depth: u32) -> Option<Expr> {
    let register = canonical_register(requested)?;
    if depth > 48 {
        return None;
    }

    for index in (0..before_index).rev() {
        let instr = &instructions[index];

        if instr.mnemonic == Mnemonic::Call && is_volatile(register) {
            return None;
        }

        // Does this instruction write the register (destination operand)?
        // Use the decoder's access info so read-only uses (test/cmp) are
        // not mistaken for writes.
        let writes = instr.op_kinds[0] == OpKind::Register
            && canonical_register(instr.op_regs[0]) == Some(register)
            && matches!(
                instr.op_accesses[0],
                OpAccess::Write | OpAccess::ReadWrite | OpAccess::CondWrite
            );
        if !writes {
            continue;
        }

        match instr.mnemonic {
            Mnemonic::Mov => {
                if instr.op_kinds[1] == OpKind::Register {
                    return resolve_register(instructions, index, instr.op_regs[1], depth + 1);
                }
                if instr.op_kinds[1] == OpKind::Memory {
                    let mem = match &instr.mem {
                        Some(m) => m,
                        None => return None,
                    };
                    if mem.size == 8 && mem.index.is_none() {
                        let base = mem.base?;
                        let base_expr =
                            resolve_register(instructions, index, base, depth + 1)?;
                        return Some(Expr::Load(Box::new(base_expr), mem.disp));
                    }
                    return None;
                }
                if let Some(v) = instr.op_imms[1] {
                    return Some(Expr::Constant(v));
                }
                return None;
            }
            Mnemonic::Lea => {
                if instr.op_kinds[1] != OpKind::Memory {
                    return None;
                }
                let mem = instr.mem.as_ref()?;
                if mem.index.is_some() {
                    return None;
                }
                let base = mem.base?;
                let base_expr = resolve_register(instructions, index, base, depth + 1)?;
                return Some(Expr::Add(Box::new(base_expr), mem.disp));
            }
            Mnemonic::Add | Mnemonic::Sub => {
                if let Some(v) = instr.op_imms[1] {
                    let base = resolve_register(instructions, index, register, depth + 1)?;
                    return Some(Expr::Add(
                        Box::new(base),
                        if instr.mnemonic == Mnemonic::Sub { -v } else { v },
                    ));
                }
                return None;
            }
            _ => return None,
        }
    }

    arg_registers(register).map(Expr::Arg)
}

fn unwrap_load_chain(expr: &Expr) -> Option<(usize, Vec<i64>)> {
    match expr {
        Expr::Arg(idx) => Some((*idx, Vec::new())),
        Expr::Load(base, off) => {
            let (idx, mut offsets) = unwrap_load_chain(base)?;
            offsets.push(*off);
            Some((idx, offsets))
        }
        _ => None,
    }
}

fn direct_call_target(module: &RemoteModule, instr: &Instr) -> Option<u32> {
    if instr.mnemonic != Mnemonic::Call {
        return None;
    }
    let target = instr.near_branch?;
    if (target as usize) < module.base
        || (target as usize) >= module.base + module.size as usize
    {
        return None;
    }
    Some((target as usize - module.base) as u32)
}

/// (mem operand, immediate) pair from a cmp instruction.
struct Comparison {
    mem: MemOperand,
    immediate: i64,
    raw_base: Register,
}

fn comparison_memory_and_immediate(instr: &Instr) -> Option<Comparison> {
    if instr.mnemonic != Mnemonic::Cmp {
        return None;
    }
    
    // (mem, imm) or (imm, mem)
    let (_mem_op, imm_op) = if instr.op_kinds[0] == OpKind::Memory && instr.op_imms[1].is_some() {
        (0usize, 1usize)
    } else if instr.op_kinds[1] == OpKind::Memory && instr.op_imms[0].is_some() {
        (1usize, 0usize)
    } else {
        return None;
    };
    let mem = instr.mem.clone()?;
    let immediate = instr.op_imms[imm_op]?;
    if mem.index.is_some() {
        
        return None;
    }
    let raw_base = mem.base?;
    
    
    Some(Comparison {
        mem,
        immediate,
        raw_base,
    })
}

struct Guard {
    root_offsets: Vec<i64>,
    scene_offset: i64,
    mode_offset: i64,
}

fn recover_remote_guard(instructions: &[Instr], name: &str) -> Result<Guard> {
    // Collect (imm, disp, base_key, root_offsets) for 1101 / 1 comparisons.
    let mut comparisons: Vec<(i64, i64, String, Vec<i64>)> = Vec::new();
    for index in 0..instructions.len() {
        let cmp = match comparison_memory_and_immediate(&instructions[index]) {
            Some(c) => c,
            None => continue,
        };
        if cmp.immediate != 1101 && cmp.immediate != 1 {
            #[cfg(debug_assertions)]
            adbg!("[autodetect] {} cmp skipped: imm={} disp={:#x} size={}",
                name,
                cmp.immediate,
                cmp.mem.disp,
                cmp.mem.size
            );
            continue;
        }
        let base = match resolve_register(instructions, index, cmp.raw_base, 0) {
            Some(b) => b,
            None => {
                #[cfg(debug_assertions)]
                adbg!("[autodetect] {} guard imm={} disp={:#x}: base {:?} resolve FAILED",
                    name,
                    cmp.immediate,
                    cmp.mem.disp,
                    cmp.raw_base
                );
                continue;
            }
        };
        let (arg, root_offsets) = match unwrap_load_chain(&base) {
            Some(c) => c,
            None => {
                #[cfg(debug_assertions)]
                adbg!("[autodetect] {} guard imm={} disp={:#x}: chain unwrap FAILED expr={}",
                    name,
                    cmp.immediate,
                    cmp.mem.disp,
                    base.key()
                );
                continue;
            }
        };
        if arg != 0 {
            #[cfg(debug_assertions)]
            adbg!("[autodetect] {} guard imm={} disp={:#x}: root arg={} (not arg0)",
                name,
                cmp.immediate,
                cmp.mem.disp,
                arg
            );
            continue;
        }
        comparisons.push((cmp.immediate, cmp.mem.disp, base.key(), root_offsets));
    }
    adbg!("[autodetect] {} scene/mode comparisons resolved: {}",
        name,
        comparisons
            .iter()
            .map(|(imm, disp, _, roots)| format!(
                "imm={}(disp={:#x}, roots={:?})",
                imm, disp, roots
            ))
            .collect::<Vec<_>>()
            .join(", ")
    );

    // Pair scene (1101) with mode (1) comparisons that share the same base expression.
    let mut triples: Vec<(Vec<i64>, i64, i64)> = Vec::new();
    for scene in comparisons.iter().filter(|c| c.0 == 1101) {
        for mode in comparisons.iter().filter(|c| c.0 == 1 && c.2 == scene.2) {
            let t = (scene.3.clone(), scene.1, mode.1);
            if !triples.contains(&t) {
                triples.push(t);
            }
        }
    }
    if triples.len() != 1 {
        bail!(
            "{}: expected one scene/mode guard, found {}",
            name,
            triples.len()
        );
    }
    let t = triples.remove(0);
    Ok(Guard {
        root_offsets: t.0,
        scene_offset: t.1,
        mode_offset: t.2,
    })
}

fn recover_call_argument_chain(
    module: &RemoteModule,
    instructions: &[Instr],
    target: u32,
    name: &str,
) -> Result<Vec<i64>> {
    let mut candidates: Vec<Vec<i64>> = Vec::new();
    for index in 0..instructions.len() {
        if direct_call_target(module, &instructions[index]) != Some(target) {
            continue;
        }
        let expr = match resolve_register(instructions, index, Register::RCX, 0) {
            Some(e) => e,
            None => continue,
        };
        if let Some((arg, offsets)) = unwrap_load_chain(&expr) {
            if arg == 0 {
                if !candidates.contains(&offsets) {
                    candidates.push(offsets);
                }
            }
        }
    }
    candidates.dedup();
    if candidates.len() != 1 {
        bail!(
            "{}: expected one call argument chain, found {}",
            name,
            candidates.len()
        );
    }
    Ok(candidates.remove(0))
}

struct MemAccess {
    raw_base: Register,
    disp: i64,
    base_key: String,
}

fn memory_accesses(instructions: &[Instr]) -> Vec<MemAccess> {
    let mut accesses = Vec::new();
    for (index, instr) in instructions.iter().enumerate() {
        for op in 0..2 {
            if instr.op_kinds[op] != OpKind::Memory {
                continue;
            }
            let mem = match &instr.mem {
                Some(m) => m,
                None => continue,
            };
            if mem.index.is_some() {
                continue;
            }
            let raw_base = match mem.base {
                Some(b) => b,
                None => continue,
            };
            let base = match resolve_register(instructions, index, raw_base, 0) {
                Some(b) => b,
                None => continue,
            };
            accesses.push(MemAccess {
                raw_base,
                disp: mem.disp,
                base_key: base.key(),
            });
        }
    }
    accesses
}

fn recover_websocket_url_offset(
    instructions: &[Instr],
    launch_expr: &Expr,
) -> Result<u32> {
    let launch_key = launch_expr.key();
    let accesses: Vec<MemAccess> = memory_accesses(instructions)
        .into_iter()
        .filter(|a| a.base_key == launch_key)
        .collect();
    let launch_displacements: HashSet<i64> = accesses.iter().map(|a| a.disp).collect();

    let mut candidates: HashSet<i64> = HashSet::new();
    for instr in instructions {
        let cmp = match comparison_memory_and_immediate(instr) {
            Some(c) => c,
            None => continue,
        };
        if cmp.immediate != 0 || cmp.mem.size != 1 {
            continue;
        }
        let string_offset = cmp.mem.disp - 23;
        if string_offset < 0 {
            continue;
        }
        // MSVC may place the long-string branch (which contains a call) before
        // the short-string marker test in address order. Correlate the marker
        // with the data/length loads and require the same raw base register.
        let same_base = accesses.iter().any(|a| {
            (a.disp == string_offset || a.disp == string_offset + 8)
                && a.raw_base == cmp.raw_base
        });
        if same_base
            && launch_displacements.contains(&string_offset)
            && launch_displacements.contains(&(string_offset + 8))
        {
            candidates.insert(string_offset);
        }
    }

    if candidates.len() != 1 {
        bail!(
            "websocket URL string: expected one offset, found {}",
            candidates.len()
        );
    }
    Ok(*candidates.iter().next().unwrap() as u32)
}

fn find_first_call(module: &RemoteModule, entry: Function) -> Result<u32> {
    let instructions = disassemble(module, entry, 0x600)?;
    for instr in &instructions {
        if let Some(target) = direct_call_target(module, instr) {
            return Ok(target);
        }
    }
    bail!(
        "no direct call found in function {:#x}",
        entry.begin
    )
}

fn assert_pointer_offsets(name: &str, offsets: &[i64]) -> Result<()> {
    if offsets.is_empty()
        || offsets
            .iter()
            .any(|o| *o < 0 || *o > 0x10000 || *o % 8 != 0)
    {
        bail!("{}: implausible pointer chain [{:?}]", name, offsets);
    }
    Ok(())
}

fn assert_field_offset(name: &str, offset: i64, alignment: i64) -> Result<()> {
    if offset < 0 || offset > 0x10000 || offset % alignment != 0 {
        bail!("{}: implausible field offset {}", name, offset);
    }
    Ok(())
}

fn contains_direct_call(module: &RemoteModule, instructions: &[Instr], target: u32) -> bool {
    instructions
        .iter()
        .any(|i| direct_call_target(module, i) == Some(target))
}

fn validate_cast_to_json_abi(instructions: &[Instr]) -> Result<()> {
    let arg1_key = Expr::Arg(1).key();
    let input_offsets: HashSet<i64> = memory_accesses(instructions)
        .into_iter()
        .filter(|a| a.base_key == arg1_key)
        .map(|a| a.disp)
        .collect();
    if !input_offsets.contains(&0) || !input_offsets.contains(&8) {
        bail!("CastToJson candidate does not read the input pointer/length pair");
    }
    Ok(())
}

// ---- Modern / legacy detection ----

struct DetectResult {
    load_start: u32,
    cdp_filter: u32,
    cast_to_json: Option<u32>,
    scene_offsets: Option<Vec<u32>>,
    mini_config: Option<MiniAppConfigStructOffsets>,
}

fn detect_modern(
    module: &RemoteModule,
    functions: &[Function],
    xrefs: &Xrefs,
    load_start: Function,
) -> Result<DetectResult> {
    let start_offset = require_unique(
        "DevToolsWebSocketServer::Start",
        &intersect_sets(&[&xrefs.start_url, &xrefs.start_failure]),
    )?;
    let filter_offset = require_unique(
        "applet-webview SendToClientFilter",
        &intersect_sets(&[&xrefs.filter_name, &xrefs.filter_file]),
    )?;
    let cast_offset = require_unique(
        "CastToJson",
        &intersect_sets(&[&xrefs.cast_name, &xrefs.cast_file]),
    )?;

    let start = require_function(functions, start_offset, "DevToolsWebSocketServer::Start")?;
    let filter = require_function(functions, filter_offset, "SendToClientFilter")?;
    let cast = require_function(functions, cast_offset, "CastToJson")?;

    let load_instructions = disassemble(module, load_start, load_start.end - load_start.begin)?;
    let start_instructions = disassemble(module, start, 0x1200)?;
    let filter_instructions = disassemble(module, filter, filter.end - filter.begin)?;
    let cast_prefix = disassemble(module, cast, 0x100)?;

    let server_chain = recover_call_argument_chain(
        module,
        &load_instructions,
        start.begin,
        "OnLoadStart -> DevToolsWebSocketServer::Start",
    )?;
    let load_guard = recover_remote_guard(&load_instructions, "OnLoadStart")?;
    let start_guard = recover_remote_guard(&start_instructions, "DevToolsWebSocketServer::Start")?;

    assert_pointer_offsets("server pointer chain", &server_chain)?;
    assert_pointer_offsets("OnLoadStart remote config chain", &load_guard.root_offsets)?;
    assert_pointer_offsets("Start remote config chain", &start_guard.root_offsets)?;
    if server_chain.len() != 2
        || load_guard.root_offsets.len() != 3
        || start_guard.root_offsets.len() != 3
    {
        bail!("unexpected modern WMPF pointer-chain depth");
    }
    if server_chain[0] != load_guard.root_offsets[0] {
        bail!("OnLoadStart server and remote-config roots disagree");
    }
    if load_guard.root_offsets[1..] != start_guard.root_offsets[1..] {
        bail!("OnLoadStart and Start remote-config chains disagree");
    }
    if load_guard.scene_offset != start_guard.scene_offset
        || load_guard.mode_offset != start_guard.mode_offset
    {
        bail!("OnLoadStart and Start remote-debug fields disagree");
    }

    let launch_expr = Expr::Load(Box::new(Expr::Arg(0)), start_guard.root_offsets[0]);
    let websocket_url_offset =
        recover_websocket_url_offset(&start_instructions, &launch_expr)?;
    assert_field_offset("scene", start_guard.scene_offset, 4)?;
    assert_field_offset("remote debug mode", start_guard.mode_offset, 4)?;
    assert_field_offset("websocket URL string", websocket_url_offset as i64, 8)?;

    if !contains_direct_call(module, &filter_instructions, cast.begin) {
        bail!("SendToClientFilter does not call the detected CastToJson");
    }
    validate_cast_to_json_abi(&cast_prefix)?;

    Ok(DetectResult {
        load_start: load_start.begin,
        cdp_filter: filter.begin,
        cast_to_json: Some(cast.begin),
        scene_offsets: None,
        mini_config: Some(MiniAppConfigStructOffsets {
            launch_config_offsets: vec![
                server_chain[0] as u32,
                server_chain[1] as u32,
                start_guard.root_offsets[0] as u32,
            ],
            remote_debug_config_offsets: vec![
                start_guard.root_offsets[1] as u32,
                start_guard.root_offsets[2] as u32,
            ],
            scene_offset: start_guard.scene_offset as u32,
            websocket_url_string_offset: websocket_url_offset,
            remote_debug_mode_offset: start_guard.mode_offset as u32,
        }),
    })
}

fn detect_legacy(
    module: &RemoteModule,
    functions: &[Function],
    xrefs: &Xrefs,
    load_start: Function,
) -> Result<DetectResult> {
    let filter_owner_offset = require_unique("SendToClientFilter", &xrefs.filter_name)?;
    let filter_owner =
        require_function(functions, filter_owner_offset, "SendToClientFilter owner")?;
    let scene_path = find_legacy_scene_path(module, functions, load_start)?;
    let scene_offsets: Vec<u32> = scene_path.iter().map(|v| *v as u32).collect();

    Ok(DetectResult {
        load_start: load_start.begin,
        cdp_filter: find_first_call(module, filter_owner)?,
        cast_to_json: None,
        scene_offsets: Some(scene_offsets),
        mini_config: None,
    })
}

fn find_legacy_scene_path(
    module: &RemoteModule,
    functions: &[Function],
    load_start: Function,
) -> Result<Vec<i64>> {
    let instructions = disassemble(module, load_start, load_start.end - load_start.begin)?;
    let mut candidates: Vec<(Vec<i64>, Vec<i64>, i64)> = Vec::new();

    for index in 0..instructions.len() {
        let target = match direct_call_target(module, &instructions[index]) {
            Some(t) => t,
            None => continue,
        };
        let expr = match resolve_register(&instructions, index, Register::RCX, 0) {
            Some(e) => e,
            None => continue,
        };
        let chain = match unwrap_load_chain(&expr) {
            Some(c) => c,
            None => continue,
        };
        if chain.0 != 0 || chain.1.len() != 2 {
            continue;
        }

        let callee = match find_function(functions, target) {
            Some(f) => f,
            None => continue,
        };
        // Most OnLoadStart callees are unrelated to the scene guard.
        if let Ok(callee_instrs) = disassemble(module, callee, 0x500) {
            if let Ok(guard) = recover_remote_guard(
                &callee_instrs,
                &format!("legacy scene helper {:#x}", callee.begin),
            ) {
                if guard.root_offsets.len() == 3 {
                    assert_pointer_offsets("legacy launch pointer chain", &chain.1)?;
                    assert_pointer_offsets(
                        "legacy remote config chain",
                        &guard.root_offsets,
                    )?;
                    assert_field_offset("legacy scene", guard.scene_offset, 4)?;
                    let c = (
                        chain.1.clone(),
                        guard.root_offsets.clone(),
                        guard.scene_offset,
                    );
                    if !candidates.contains(&c) {
                        candidates.push(c);
                    }
                }
            }
        }
    }

    if candidates.len() != 1 {
        bail!(
            "legacy scene path: expected one candidate, found {}",
            candidates.len()
        );
    }
    let c = candidates.remove(0);
    let mut offsets = c.0;
    offsets.extend(c.1);
    offsets.push(c.2);
    Ok(offsets)
}

// ---- Entry point ----

/// Run full auto-detection against the target process.
/// `base` and `size` refer to the target module (flue.dll / WeChatAppEx.exe)
/// mapped in the remote process.
pub fn detect(pid: u32, base: usize, size: u32, version: u32) -> Result<AddressConfig> {
    if size == 0 {
        bail!("module size is 0");
    }

    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_QUERY_INFORMATION, PROCESS_VM_READ,
    };
    let handle = unsafe { OpenProcess(PROCESS_QUERY_INFORMATION | PROCESS_VM_READ, false, pid) }
        .context("OpenProcess for auto-detect")?;

    // Always close the process handle, including on every early-return path.
    let result = detect_with_handle(handle, base, size, version);
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

fn detect_with_handle(
    handle: windows::Win32::Foundation::HANDLE,
    base: usize,
    size: u32,
    version: u32,
) -> Result<AddressConfig> {
    let module = RemoteModule { handle, base, size };
    adbg!("[autodetect] parsing PE sections...");
    let sections = parse_pe_sections(&module)?;
    adbg!("[autodetect] sections: {}; loading .pdata functions...",
        sections.len()
    );
    let functions = load_functions(&module, &sections)?;
    adbg!("[autodetect] functions: {}; scanning anchor strings...", functions.len());
    let targets = build_string_targets(&module, &sections)?;
    adbg!("[autodetect] scanning LEA xrefs...");
    let xrefs = find_xref_functions(&module, &sections, &functions, &targets)?;
    adbg!("[autodetect] xrefs: loadStart=({}+{}) filterName={} filterFile={} castName={} castFile={} startUrl={} startFailure={}",
        xrefs.load_file.len(), xrefs.load_name.len(),
        xrefs.filter_name.len(), xrefs.filter_file.len(),
        xrefs.cast_name.len(), xrefs.cast_file.len(),
        xrefs.start_url.len(), xrefs.start_failure.len()
    );

    let load_start_offset = require_unique(
        "AppletIndexContainer::OnLoadStart",
        &intersect_sets(&[&xrefs.load_file, &xrefs.load_name]),
    )?;
    let load_start = require_function(
        &functions,
        load_start_offset,
        "AppletIndexContainer::OnLoadStart",
    )?;

    let modern_anchors_present = [
        &xrefs.filter_file,
        &xrefs.cast_name,
        &xrefs.cast_file,
        &xrefs.start_url,
        &xrefs.start_failure,
    ]
    .iter()
    .all(|s| !s.is_empty());

    let result = if modern_anchors_present {
        match detect_modern(&module, &functions, &xrefs, load_start) {
            Ok(r) => r,
            Err(e) => {
                // Old builds have one SendToClientFilter owner and use the legacy
                // first-call hook. New builds have multiple owners, so silently
                // falling back there could select the wrong filter.
                if xrefs.filter_name.len() != 1 {
                    return Err(e.context("modern WMPF layout validation failed"));
                }
                detect_legacy(&module, &functions, &xrefs, load_start)?
            }
        }
    } else {
        detect_legacy(&module, &functions, &xrefs, load_start)?
    };

    Ok(AddressConfig {
        version,
        load_start_hook_offset: to_hex(result.load_start),
        cdp_filter_hook_offset: to_hex(result.cdp_filter),
        cast_to_json_hook_offset: result.cast_to_json.map(to_hex),
        scene_offsets: result.scene_offsets,
        mini_app_config_struct_offsets: result.mini_config,
    })
}
