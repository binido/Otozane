//! Native LADSPA shared library validation, loading, and descriptor lookup.

use super::ffi::{LadspaDescriptor, LadspaDescriptorFn};
use std::collections::{HashMap, HashSet};
use std::ffi::c_ulong;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const MAX_DESCRIPTORS: c_ulong = 4096;
const MAX_TABLE_BYTES: u64 = 16 * 1024 * 1024;
const MAX_STRTAB_BYTES: u64 = 64 * 1024 * 1024;
const MAX_SYMBOLS: usize = 262_144;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_SECTION_HEADERS: usize = 4096;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const MAX_PROGRAM_HEADERS: usize = 256;
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const LADSPA_SYMBOL: &[u8] = b"ladspa_descriptor";
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_LOAD_COMMANDS: u32 = 4096;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MAX_TRIE_STEPS: usize = 256;
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const MACHO_LADSPA_SYMBOL: &[u8] = b"_ladspa_descriptor";

pub(super) struct Module {
    descriptor_fn: LadspaDescriptorFn,
    _library: libloading::os::unix::Library,
}

// SAFETY: `Library` and `LadspaDescriptorFn` are immutable after `dlopen`; LADSPA descriptors are static.
unsafe impl Send for Module {}
// SAFETY: descriptor lookup is read-only and thread-safe.
unsafe impl Sync for Module {}

static MODULES: OnceLock<Mutex<HashMap<PathBuf, Weak<Module>>>> = OnceLock::new();

impl Module {
    pub(super) fn load(binary: &Path) -> Result<Arc<Self>, String> {
        if !binary.exists() {
            return Err(format!("{} does not exist", binary.display()));
        }
        let path = binary
            .canonicalize()
            .map_err(|e| format!("{}: {e}", binary.display()))?;
        let cache = MODULES.get_or_init(|| Mutex::new(HashMap::new()));
        let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(module) = guard.get(&path).and_then(Weak::upgrade) {
            return Ok(module);
        }
        let module = Arc::new(Self::open(&path)?);
        guard.retain(|_, m| m.strong_count() > 0);
        guard.insert(path, Arc::downgrade(&module));
        Ok(module)
    }

    fn open(binary: &Path) -> Result<Self, String> {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        validate_binary(binary)?;
        #[cfg(target_os = "macos")]
        let flags = RTLD_NOW | RTLD_LOCAL | libc::RTLD_FIRST;
        #[cfg(not(target_os = "macos"))]
        let flags = RTLD_NOW | RTLD_LOCAL;

        // SAFETY: binary format, host architecture, and `ladspa_descriptor` export
        // were statically verified above; discovery runs inside an isolated scan helper.
        let library = unsafe { Library::open(Some(binary), flags) }
            .map_err(|e| format!("cannot load {}: {e}", binary.display()))?;
        // SAFETY: LADSPA modules export `ladspa_descriptor` with the standard C signature.
        let sym = unsafe { library.get::<LadspaDescriptorFn>(b"ladspa_descriptor\0") }
            .map_err(|_| format!("{}: missing ladspa_descriptor symbol", binary.display()))?;
        let descriptor_fn = *sym;
        Ok(Self {
            descriptor_fn,
            _library: library,
        })
    }

    pub(super) fn descriptors(&self) -> Result<Vec<*const LadspaDescriptor>, String> {
        let mut out = Vec::new();
        for index in 0..MAX_DESCRIPTORS {
            // SAFETY: `ladspa_descriptor` returns either a static descriptor or null past the end.
            let ptr = unsafe { (self.descriptor_fn)(index) };
            if ptr.is_null() {
                break;
            }
            out.push(ptr);
        }
        if out.len() as c_ulong == MAX_DESCRIPTORS {
            // SAFETY: probe one past the limit to distinguish an exact limit from a broken table.
            let extra = unsafe { (self.descriptor_fn)(MAX_DESCRIPTORS) };
            if !extra.is_null() {
                return Err("LADSPA library contains too many descriptors".into());
            }
        }
        if out.is_empty() {
            return Err("LADSPA library contains no descriptors".into());
        }
        Ok(out)
    }

    pub(super) fn find_descriptor(&self, uid: u64) -> Result<*const LadspaDescriptor, String> {
        let mut matched = None;
        for ptr in self.descriptors()? {
            // SAFETY: `ptr` is a non-null static descriptor owned by `self`.
            let desc = unsafe { &*ptr };
            if desc.unique_id == uid {
                if matched.is_some() {
                    return Err(format!(
                        "LADSPA library contains duplicate UniqueID '{uid}'"
                    ));
                }
                matched = Some(ptr);
            }
        }
        matched.ok_or_else(|| format!("LADSPA descriptor with UniqueID '{uid}' not found"))
    }
}

#[cfg(target_os = "macos")]
pub(super) fn validate_binary(path: &Path) -> Result<(), String> {
    use crate::vst3::macho::{Arch, host_slice_range};
    if !path.is_file() {
        return Err("expected a macOS LADSPA shared library file".into());
    }
    let host = Arch::host().ok_or("unsupported macOS architecture")?;
    let (slice_offset, slice_size) = host_slice_range(path, host)?;
    let mut file =
        std::fs::File::open(path).map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    if !macho_slice_exports_symbol(&mut file, slice_offset, slice_size, MACHO_LADSPA_SYMBOL)? {
        return Err(format!(
            "{}: missing ladspa_descriptor symbol",
            path.display()
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
pub(super) fn validate_binary(path: &Path) -> Result<(), String> {
    if !path.is_file() {
        return Err("expected a Linux LADSPA shared library file".into());
    }
    let mut file = std::fs::File::open(path).map_err(|e| format!("LADSPA ELF header: {e}"))?;
    let len = file
        .metadata()
        .map_err(|e| format!("LADSPA ELF header: {e}"))?
        .len();
    let mut header = [0; 20];
    file.read_exact(&mut header)
        .map_err(|e| format!("LADSPA ELF header: {e}"))?;
    validate_elf_header(&header, std::env::consts::ARCH)?;
    if !elf64_exports_symbol(&mut file, len, LADSPA_SYMBOL)? {
        return Err(format!(
            "{}: missing ladspa_descriptor symbol",
            path.display()
        ));
    }
    Ok(())
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn validate_elf_header(header: &[u8; 20], host_arch: &str) -> Result<(), String> {
    let magic_be = u32::from_be_bytes([header[0], header[1], header[2], header[3]]);
    let magic_le = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    if matches!(
        magic_be,
        0xfeed_face | 0xfeed_facf | 0xcafe_babe | 0xcafe_babf
    ) || matches!(magic_le, 0xfeed_face | 0xfeed_facf)
    {
        return Err("not a Linux ELF shared library (Mach-O binary)".into());
    }
    if &header[..4] != b"\x7fELF" {
        return Err("not an ELF shared library".into());
    }
    if header[4] != 2 || header[5] != 1 || header[6] != 1 {
        return Err("expected a 64-bit little-endian ELF shared library".into());
    }
    let file_type = u16::from_le_bytes([header[16], header[17]]);
    if file_type != 3 {
        return Err(format!(
            "ELF file is not a shared library (file type {file_type})"
        ));
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = match host_arch {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err(format!("unsupported Linux architecture '{host_arch}'")),
    };
    if machine != expected {
        return Err(format!(
            "wrong architecture: ELF machine {machine}, expected {expected} ({host_arch})"
        ));
    }
    Ok(())
}

fn read_exact_at<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
    offset: u64,
    size: u64,
    limit: u64,
    label: &str,
) -> Result<Vec<u8>, String> {
    if size > limit {
        return Err(format!("{label} exceeds size limit"));
    }
    let end = offset
        .checked_add(size)
        .ok_or_else(|| format!("{label} offset overflow"))?;
    if end > file_len {
        return Err(format!("{label} is truncated"));
    }
    r.seek(SeekFrom::Start(offset))
        .map_err(|e| format!("cannot seek to {label}: {e}"))?;
    let mut buf = vec![0u8; size as usize];
    r.read_exact(&mut buf)
        .map_err(|e| format!("cannot read {label}: {e}"))?;
    Ok(buf)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn read_u16_le(bytes: &[u8], off: usize) -> Option<u16> {
    Some(u16::from_le_bytes(
        bytes.get(off..off + 2)?.try_into().ok()?,
    ))
}

fn read_u32_le(bytes: &[u8], off: usize) -> Option<u32> {
    Some(u32::from_le_bytes(
        bytes.get(off..off + 4)?.try_into().ok()?,
    ))
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn read_u64_le(bytes: &[u8], off: usize) -> Option<u64> {
    Some(u64::from_le_bytes(
        bytes.get(off..off + 8)?.try_into().ok()?,
    ))
}

fn cstr_at(table: &[u8], offset: usize) -> Option<&[u8]> {
    let tail = table.get(offset..)?;
    let nul = tail.iter().position(|&b| b == 0)?;
    Some(&tail[..nul])
}

/// Statically checks whether a 64-bit little-endian Mach-O slice exports `target`
/// (for example `b"_ladspa_descriptor"`), without invoking `dlopen`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macho_slice_exports_symbol<R: Read + Seek>(
    r: &mut R,
    slice_offset: u64,
    slice_size: u64,
    target: &[u8],
) -> Result<bool, String> {
    const MH_MAGIC_64: u32 = 0xfeed_facf;
    const LC_SYMTAB: u32 = 0x0000_0002;
    const LC_DYLD_INFO: u32 = 0x0000_0022;
    const LC_DYLD_INFO_ONLY: u32 = 0x8000_0022;
    const LC_DYLD_EXPORTS_TRIE: u32 = 0x8000_0033;

    let file_end = slice_offset
        .checked_add(slice_size)
        .ok_or("Mach-O slice range overflow")?;
    let header = read_exact_at(r, file_end, slice_offset, 32, 32, "Mach-O 64-bit header")?;
    if read_u32_le(&header, 0) != Some(MH_MAGIC_64) {
        return Err("expected a 64-bit little-endian Mach-O slice".into());
    }
    let ncmds = read_u32_le(&header, 16).unwrap_or(0);
    let sizeofcmds = u64::from(read_u32_le(&header, 20).unwrap_or(0));
    if ncmds > MAX_LOAD_COMMANDS {
        return Err("Mach-O load command count exceeds limit".into());
    }
    if sizeofcmds
        .checked_add(32)
        .is_none_or(|end| end > slice_size)
    {
        return Err("Mach-O load commands extend past slice".into());
    }
    let cmds = read_exact_at(
        r,
        file_end,
        slice_offset + 32,
        sizeofcmds,
        MAX_TABLE_BYTES,
        "Mach-O load commands",
    )?;

    let mut export_trie: Option<(u64, u64)> = None;
    let mut symtab: Option<(u64, u32, u64, u64)> = None;
    let mut cursor = 0usize;

    for _ in 0..ncmds {
        if cursor + 8 > cmds.len() {
            return Err("Mach-O load commands are truncated".into());
        }
        let cmd = read_u32_le(&cmds, cursor).unwrap_or(0);
        let cmdsize = read_u32_le(&cmds, cursor + 4).unwrap_or(0) as usize;
        if cmdsize < 8 || cursor.checked_add(cmdsize).is_none_or(|e| e > cmds.len()) {
            return Err("Mach-O load command size is invalid".into());
        }
        let body = &cmds[cursor..cursor + cmdsize];
        match cmd {
            LC_DYLD_EXPORTS_TRIE if body.len() >= 16 => {
                let off = u64::from(read_u32_le(body, 8).unwrap_or(0));
                let size = u64::from(read_u32_le(body, 12).unwrap_or(0));
                if size > 0 {
                    export_trie = Some((off, size));
                }
            }
            LC_DYLD_INFO | LC_DYLD_INFO_ONLY if body.len() >= 48 => {
                let off = u64::from(read_u32_le(body, 40).unwrap_or(0));
                let size = u64::from(read_u32_le(body, 44).unwrap_or(0));
                if size > 0 && export_trie.is_none() {
                    export_trie = Some((off, size));
                }
            }
            LC_SYMTAB if body.len() >= 24 => {
                let symoff = u64::from(read_u32_le(body, 8).unwrap_or(0));
                let nsyms = read_u32_le(body, 12).unwrap_or(0);
                let stroff = u64::from(read_u32_le(body, 16).unwrap_or(0));
                let strsize = u64::from(read_u32_le(body, 20).unwrap_or(0));
                symtab = Some((symoff, nsyms, stroff, strsize));
            }
            _ => {}
        }
        cursor += cmdsize;
    }

    if let Some((off, size)) = export_trie {
        if off.checked_add(size).is_none_or(|e| e > slice_size) {
            return Err("Mach-O export trie extends past slice".into());
        }
        let trie = read_exact_at(
            r,
            file_end,
            slice_offset + off,
            size,
            MAX_TABLE_BYTES,
            "Mach-O export trie",
        )?;
        return macho_trie_contains(&trie, target);
    }

    if let Some((symoff, nsyms, stroff, strsize)) = symtab {
        let count = (nsyms as usize).min(MAX_SYMBOLS);
        let sym_bytes_len = (count as u64)
            .checked_mul(16)
            .ok_or("Mach-O symtab size overflow")?;
        if symoff
            .checked_add(sym_bytes_len)
            .is_none_or(|e| e > slice_size)
            || stroff.checked_add(strsize).is_none_or(|e| e > slice_size)
        {
            return Err("Mach-O symbol table extends past slice".into());
        }
        let syms = read_exact_at(
            r,
            file_end,
            slice_offset + symoff,
            sym_bytes_len,
            MAX_TABLE_BYTES,
            "Mach-O symbol table",
        )?;
        let strs = read_exact_at(
            r,
            file_end,
            slice_offset + stroff,
            strsize,
            MAX_STRTAB_BYTES,
            "Mach-O string table",
        )?;
        for entry in syms.as_chunks::<16>().0 {
            let n_strx = read_u32_le(entry, 0).unwrap_or(0) as usize;
            let n_type = entry[4];
            // Defined, non-debug, externally visible (not private external) symbol.
            let is_stab = (n_type & 0xe0) != 0;
            let is_ext = (n_type & 0x01) != 0;
            let is_pext = (n_type & 0x10) != 0;
            let kind = n_type & 0x0e;
            let is_defined = matches!(kind, 0x02 | 0x0a | 0x0e); // N_ABS | N_INDR | N_SECT
            if !is_stab
                && is_ext
                && !is_pext
                && is_defined
                && cstr_at(&strs, n_strx) == Some(target)
            {
                return Ok(true);
            }
        }
    }

    Ok(false)
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn read_uleb128(bytes: &[u8], cursor: &mut usize) -> Result<u64, String> {
    let mut result = 0u64;
    let mut shift = 0u32;
    loop {
        let byte = *bytes
            .get(*cursor)
            .ok_or("Mach-O export trie is truncated (ULEB128)")?;
        *cursor += 1;
        let low = u64::from(byte & 0x7f);
        if shift >= 64 || (shift == 63 && low > 1) {
            return Err("Mach-O export trie ULEB128 overflow".into());
        }
        result |= low << shift;
        if (byte & 0x80) == 0 {
            return Ok(result);
        }
        shift += 7;
    }
}

/// Walks an Apple dyld export trie looking for an exact exported `target` symbol.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn macho_trie_contains(trie: &[u8], target: &[u8]) -> Result<bool, String> {
    if trie.is_empty() {
        return Ok(false);
    }
    let mut node_off = 0usize;
    let mut remaining = target;
    let mut visited = HashSet::new();
    for _ in 0..MAX_TRIE_STEPS {
        if node_off >= trie.len() {
            return Err("Mach-O export trie node offset out of bounds".into());
        }
        if !visited.insert(node_off) {
            return Err("Mach-O export trie contains a cycle".into());
        }
        let mut cursor = node_off;
        let terminal_size = usize::try_from(read_uleb128(trie, &mut cursor)?)
            .map_err(|_| "Mach-O export trie terminal size overflow")?;
        if cursor
            .checked_add(terminal_size)
            .is_none_or(|e| e > trie.len())
        {
            return Err("Mach-O export trie terminal info is truncated".into());
        }
        if remaining.is_empty() {
            return Ok(terminal_size > 0);
        }
        cursor += terminal_size;
        let child_count = *trie
            .get(cursor)
            .ok_or("Mach-O export trie missing child count")?;
        cursor += 1;
        let mut next_node = None;
        for _ in 0..child_count {
            let tail = trie
                .get(cursor..)
                .ok_or("Mach-O export trie child edge is truncated")?;
            let nul = tail
                .iter()
                .position(|&b| b == 0)
                .ok_or("Mach-O export trie edge label missing NUL terminator")?;
            let edge = &tail[..nul];
            cursor += nul + 1;
            let child_off = usize::try_from(read_uleb128(trie, &mut cursor)?)
                .map_err(|_| "Mach-O export trie child offset overflow")?;
            if !edge.is_empty() && remaining.starts_with(edge) {
                remaining = &remaining[edge.len()..];
                next_node = Some(child_off);
                break;
            }
        }
        let Some(next) = next_node else {
            return Ok(false);
        };
        node_off = next;
    }
    Err("Mach-O export trie exceeded traversal depth limit".into())
}

/// Statically checks whether a 64-bit little-endian ELF shared library exports `target`
/// (`ladspa_descriptor`) in `.dynsym`/`.dynstr` (with `PT_DYNAMIC` fallback when
/// section headers are absent), without invoking `dlopen`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(super) fn elf64_exports_symbol<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
    target: &[u8],
) -> Result<bool, String> {
    const SHT_STRTAB: u32 = 3;
    const SHT_DYNSYM: u32 = 11;

    let ehdr = read_exact_at(r, file_len, 0, 64, 64, "ELF64 header")?;
    let e_phoff = read_u64_le(&ehdr, 32).unwrap_or(0);
    let e_shoff = read_u64_le(&ehdr, 40).unwrap_or(0);
    let e_phentsize = read_u16_le(&ehdr, 54).unwrap_or(0);
    let e_phnum = read_u16_le(&ehdr, 56).unwrap_or(0) as usize;
    let e_shentsize = read_u16_le(&ehdr, 58).unwrap_or(0);
    let e_shnum = read_u16_le(&ehdr, 60).unwrap_or(0) as usize;

    // Primary path: inspect SHT_DYNSYM and its linked SHT_STRTAB section.
    if e_shoff > 0 && e_shnum > 0 {
        if e_shentsize < 64 {
            return Err("invalid ELF64 section header entry size".into());
        }
        if e_shnum > MAX_SECTION_HEADERS {
            return Err("ELF64 section header count exceeds limit".into());
        }
        let sh_table_size = (e_shnum as u64)
            .checked_mul(u64::from(e_shentsize))
            .ok_or("ELF64 section header table overflow")?;
        let shdrs = read_exact_at(
            r,
            file_len,
            e_shoff,
            sh_table_size,
            MAX_TABLE_BYTES,
            "ELF64 section headers",
        )?;
        let sh_stride = usize::from(e_shentsize);
        let mut saw_dynsym = false;

        for idx in 0..e_shnum {
            let sh = &shdrs[idx * sh_stride..(idx + 1) * sh_stride];
            let sh_type = read_u32_le(sh, 4).unwrap_or(0);
            if sh_type != SHT_DYNSYM {
                continue;
            }
            saw_dynsym = true;
            let sym_off = read_u64_le(sh, 24).unwrap_or(0);
            let sym_size = read_u64_le(sh, 32).unwrap_or(0);
            let str_idx = read_u32_le(sh, 40).unwrap_or(0) as usize;
            let entsize = read_u64_le(sh, 56).unwrap_or(0);
            if entsize < 24 || str_idx >= e_shnum {
                return Err("malformed ELF64 .dynsym section header".into());
            }
            let str_sh = &shdrs[str_idx * sh_stride..(str_idx + 1) * sh_stride];
            if read_u32_le(str_sh, 4).unwrap_or(0) != SHT_STRTAB {
                return Err("ELF64 .dynsym link does not reference a string table".into());
            }
            let str_off = read_u64_le(str_sh, 24).unwrap_or(0);
            let str_size = read_u64_le(str_sh, 32).unwrap_or(0);

            let dynsym = read_exact_at(
                r,
                file_len,
                sym_off,
                sym_size,
                MAX_TABLE_BYTES,
                "ELF64 .dynsym",
            )?;
            let dynstr = read_exact_at(
                r,
                file_len,
                str_off,
                str_size,
                MAX_STRTAB_BYTES,
                "ELF64 .dynstr",
            )?;
            if elf64_dynsym_contains(&dynsym, entsize as usize, &dynstr, target) {
                return Ok(true);
            }
        }
        if saw_dynsym {
            return Ok(false);
        }
    }

    // Fallback when section headers are stripped: inspect PT_DYNAMIC via PT_LOAD.
    if e_phoff > 0 && e_phnum > 0 {
        return elf64_dynamic_exports_symbol(r, file_len, e_phoff, e_phentsize, e_phnum, target);
    }

    Ok(false)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn elf64_sym_matches(sym: &[u8], dynstr: &[u8], target: &[u8]) -> bool {
    const STB_GLOBAL: u8 = 1;
    const STB_WEAK: u8 = 2;
    const STV_DEFAULT: u8 = 0;
    const STV_PROTECTED: u8 = 3;
    const SHN_UNDEF: u16 = 0;

    let Some(st_name) = read_u32_le(sym, 0) else {
        return false;
    };
    let Some(&st_info) = sym.get(4) else {
        return false;
    };
    let Some(&st_other) = sym.get(5) else {
        return false;
    };
    let Some(st_shndx) = read_u16_le(sym, 6) else {
        return false;
    };
    let bind = st_info >> 4;
    let vis = st_other & 0x3;
    matches!(bind, STB_GLOBAL | STB_WEAK)
        && matches!(vis, STV_DEFAULT | STV_PROTECTED)
        && st_shndx != SHN_UNDEF
        && cstr_at(dynstr, st_name as usize) == Some(target)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn elf64_dynsym_contains(dynsym: &[u8], entsize: usize, dynstr: &[u8], target: &[u8]) -> bool {
    if entsize < 24 {
        return false;
    }
    let count = (dynsym.len() / entsize).min(MAX_SYMBOLS);
    for idx in 0..count {
        let sym = &dynsym[idx * entsize..idx * entsize + 24];
        if elf64_sym_matches(sym, dynstr, target) {
            return true;
        }
    }
    false
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn elf64_dynamic_exports_symbol<R: Read + Seek>(
    r: &mut R,
    file_len: u64,
    e_phoff: u64,
    e_phentsize: u16,
    e_phnum: usize,
    target: &[u8],
) -> Result<bool, String> {
    const PT_LOAD: u32 = 1;
    const PT_DYNAMIC: u32 = 2;
    const DT_NULL: u64 = 0;
    const DT_HASH: u64 = 4;
    const DT_STRTAB: u64 = 5;
    const DT_SYMTAB: u64 = 6;
    const DT_STRSZ: u64 = 10;
    const DT_SYMENT: u64 = 11;
    const DT_GNU_HASH: u64 = 0x6fff_fef5;

    if e_phentsize < 56 || e_phnum > MAX_PROGRAM_HEADERS {
        return Err("invalid ELF64 program header table".into());
    }
    let ph_size = (e_phnum as u64)
        .checked_mul(u64::from(e_phentsize))
        .ok_or("ELF64 program header table overflow")?;
    let phdrs = read_exact_at(
        r,
        file_len,
        e_phoff,
        ph_size,
        MAX_TABLE_BYTES,
        "ELF64 program headers",
    )?;
    let ph_stride = usize::from(e_phentsize);
    let mut loads = Vec::new();
    let mut dynamic_loc = None;
    for idx in 0..e_phnum {
        let ph = &phdrs[idx * ph_stride..(idx + 1) * ph_stride];
        let p_type = read_u32_le(ph, 0).unwrap_or(0);
        let p_offset = read_u64_le(ph, 8).unwrap_or(0);
        let p_vaddr = read_u64_le(ph, 16).unwrap_or(0);
        let p_filesz = read_u64_le(ph, 32).unwrap_or(0);
        if p_type == PT_LOAD {
            loads.push((p_vaddr, p_offset, p_filesz));
        } else if p_type == PT_DYNAMIC {
            dynamic_loc = Some((p_offset, p_filesz));
        }
    }
    let Some((dyn_off, dyn_size)) = dynamic_loc else {
        return Ok(false);
    };
    let vaddr_to_offset = |vaddr: u64| -> Option<u64> {
        loads.iter().find_map(|&(seg_vaddr, seg_off, seg_filesz)| {
            let delta = vaddr.checked_sub(seg_vaddr)?;
            if delta < seg_filesz {
                seg_off.checked_add(delta)
            } else {
                None
            }
        })
    };

    let dyn_bytes = read_exact_at(
        r,
        file_len,
        dyn_off,
        dyn_size,
        MAX_TABLE_BYTES,
        "ELF64 PT_DYNAMIC",
    )?;
    let mut strtab_va = None;
    let mut symtab_va = None;
    let mut strsz = None;
    let mut syment = 24u64;
    let mut sysv_hash_va = None;
    let mut gnu_hash_va = None;
    for entry in dyn_bytes.as_chunks::<16>().0 {
        let tag = read_u64_le(entry, 0).unwrap_or(0);
        let val = read_u64_le(entry, 8).unwrap_or(0);
        match tag {
            DT_NULL => break,
            DT_STRTAB => strtab_va = Some(val),
            DT_SYMTAB => symtab_va = Some(val),
            DT_STRSZ => strsz = Some(val),
            DT_SYMENT => syment = val,
            DT_HASH => sysv_hash_va = Some(val),
            DT_GNU_HASH => gnu_hash_va = Some(val),
            _ => {}
        }
    }
    let (Some(str_va), Some(sym_va), Some(str_len)) = (strtab_va, symtab_va, strsz) else {
        return Ok(false);
    };
    if syment < 24 {
        return Err("invalid ELF64 DT_SYMENT".into());
    }
    let (Some(str_off), Some(sym_off)) = (vaddr_to_offset(str_va), vaddr_to_offset(sym_va)) else {
        return Ok(false);
    };
    let dynstr = read_exact_at(
        r,
        file_len,
        str_off,
        str_len,
        MAX_STRTAB_BYTES,
        "ELF64 dynamic string table",
    )?;

    if let Some(hash_va) = sysv_hash_va
        && let Some(hash_off) = vaddr_to_offset(hash_va)
    {
        let hdr = read_exact_at(r, file_len, hash_off, 8, 8, "ELF64 DT_HASH")?;
        let nchain = read_u32_le(&hdr, 4).unwrap_or(0) as usize;
        let count = nchain.min(MAX_SYMBOLS);
        let sym_bytes_len = (count as u64)
            .checked_mul(syment)
            .ok_or("ELF64 DT_SYMTAB size overflow")?;
        let dynsym = read_exact_at(
            r,
            file_len,
            sym_off,
            sym_bytes_len,
            MAX_TABLE_BYTES,
            "ELF64 DT_SYMTAB",
        )?;
        return Ok(elf64_dynsym_contains(
            &dynsym,
            syment as usize,
            &dynstr,
            target,
        ));
    }

    if let Some(hash_va) = gnu_hash_va
        && let Some(hash_off) = vaddr_to_offset(hash_va)
    {
        let hdr = read_exact_at(r, file_len, hash_off, 16, 16, "ELF64 DT_GNU_HASH")?;
        let nbuckets = read_u32_le(&hdr, 0).unwrap_or(0);
        let symoffset = read_u32_le(&hdr, 4).unwrap_or(0);
        let bloom_size = read_u32_le(&hdr, 8).unwrap_or(0);
        if nbuckets == 0 {
            return Ok(false);
        }
        let mut h = 5381u32;
        for &b in target {
            h = h.wrapping_mul(33).wrapping_add(u32::from(b));
        }
        let buckets_off = hash_off
            .checked_add(16)
            .and_then(|o| o.checked_add(u64::from(bloom_size).checked_mul(8)?))
            .ok_or("ELF64 DT_GNU_HASH offset overflow")?;
        let bucket_idx = u64::from(h % nbuckets);
        let bucket_bytes = read_exact_at(
            r,
            file_len,
            buckets_off
                .checked_add(bucket_idx * 4)
                .ok_or("ELF64 DT_GNU_HASH bucket overflow")?,
            4,
            4,
            "ELF64 DT_GNU_HASH bucket",
        )?;
        let mut sym_idx = read_u32_le(&bucket_bytes, 0).unwrap_or(0);
        if sym_idx < symoffset {
            return Ok(false);
        }
        let chains_off = buckets_off
            .checked_add(u64::from(nbuckets).checked_mul(4).ok_or("overflow")?)
            .ok_or("ELF64 DT_GNU_HASH chains overflow")?;
        for _ in 0..4096 {
            let chain_slot = u64::from(sym_idx - symoffset);
            let chain_bytes = read_exact_at(
                r,
                file_len,
                chains_off
                    .checked_add(chain_slot * 4)
                    .ok_or("ELF64 DT_GNU_HASH chain overflow")?,
                4,
                4,
                "ELF64 DT_GNU_HASH chain",
            )?;
            let chain_val = read_u32_le(&chain_bytes, 0).unwrap_or(0);
            if (chain_val | 1) == (h | 1) {
                let entry_off = sym_off
                    .checked_add(u64::from(sym_idx).checked_mul(syment).ok_or("overflow")?)
                    .ok_or("ELF64 symbol offset overflow")?;
                let sym = read_exact_at(r, file_len, entry_off, 24, 24, "ELF64 symbol")?;
                if elf64_sym_matches(&sym, &dynstr, target) {
                    return Ok(true);
                }
            }
            if (chain_val & 1) != 0 {
                break;
            }
            sym_idx = sym_idx
                .checked_add(1)
                .ok_or("ELF64 DT_GNU_HASH symbol index overflow")?;
        }
    }

    Ok(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn build_synthetic_elf64(sym_name: &[u8], bind: u8, vis: u8, shndx: u16) -> Vec<u8> {
        let mut img = vec![0u8; 64];
        img[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        img[16..18].copy_from_slice(&3u16.to_le_bytes()); // ET_DYN
        img[18..20].copy_from_slice(&62u16.to_le_bytes()); // EM_X86_64

        // .dynstr right after ELF header (offset 64)
        let str_off = img.len() as u64;
        img.push(0); // index 0 = ""
        let name_off = (img.len() as u64 - str_off) as u32;
        img.extend_from_slice(sym_name);
        img.push(0);
        let str_size = img.len() as u64 - str_off;

        // .dynsym: 2 entries (index 0 = STN_UNDEF, index 1 = test symbol)
        let sym_off = img.len() as u64;
        img.extend_from_slice(&[0u8; 24]); // null symbol
        let mut sym = [0u8; 24];
        sym[0..4].copy_from_slice(&name_off.to_le_bytes());
        sym[4] = (bind << 4) | 2; // STT_FUNC
        sym[5] = vis;
        sym[6..8].copy_from_slice(&shndx.to_le_bytes());
        img.extend_from_slice(&sym);
        let sym_size = img.len() as u64 - sym_off;

        // Section headers: 0=NULL, 1=.dynstr (SHT_STRTAB=3), 2=.dynsym (SHT_DYNSYM=11)
        let sh_off = img.len() as u64;
        img.extend_from_slice(&[0u8; 64]); // section 0

        let mut sh_str = [0u8; 64];
        sh_str[4..8].copy_from_slice(&3u32.to_le_bytes()); // SHT_STRTAB
        sh_str[24..32].copy_from_slice(&str_off.to_le_bytes());
        sh_str[32..40].copy_from_slice(&str_size.to_le_bytes());
        img.extend_from_slice(&sh_str);

        let mut sh_sym = [0u8; 64];
        sh_sym[4..8].copy_from_slice(&11u32.to_le_bytes()); // SHT_DYNSYM
        sh_sym[24..32].copy_from_slice(&sym_off.to_le_bytes());
        sh_sym[32..40].copy_from_slice(&sym_size.to_le_bytes());
        sh_sym[40..44].copy_from_slice(&1u32.to_le_bytes()); // sh_link = 1 (.dynstr)
        sh_sym[56..64].copy_from_slice(&24u64.to_le_bytes()); // sh_entsize = 24
        img.extend_from_slice(&sh_sym);

        img[40..48].copy_from_slice(&sh_off.to_le_bytes()); // e_shoff
        img[58..60].copy_from_slice(&64u16.to_le_bytes()); // e_shentsize
        img[60..62].copy_from_slice(&3u16.to_le_bytes()); // e_shnum
        img
    }

    #[test]
    fn elf_header_validation_accepts_host_and_rejects_wrong_arch_or_os() {
        let mut x86_64_so = [0u8; 20];
        x86_64_so[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        x86_64_so[16..18].copy_from_slice(&3u16.to_le_bytes());
        x86_64_so[18..20].copy_from_slice(&62u16.to_le_bytes());
        assert!(validate_elf_header(&x86_64_so, "x86_64").is_ok());
        assert!(
            validate_elf_header(&x86_64_so, "aarch64")
                .unwrap_err()
                .contains("wrong architecture")
        );

        let mut aarch64_so = x86_64_so;
        aarch64_so[18..20].copy_from_slice(&183u16.to_le_bytes());
        assert!(validate_elf_header(&aarch64_so, "aarch64").is_ok());
        assert!(
            validate_elf_header(&aarch64_so, "x86_64")
                .unwrap_err()
                .contains("wrong architecture")
        );

        let mut macho = [0u8; 20];
        macho[..4].copy_from_slice(&0xfeed_facfu32.to_le_bytes());
        assert!(
            validate_elf_header(&macho, "x86_64")
                .unwrap_err()
                .contains("Mach-O binary")
        );

        let mut elf_exec = x86_64_so;
        elf_exec[16..18].copy_from_slice(&2u16.to_le_bytes());
        assert!(
            validate_elf_header(&elf_exec, "x86_64")
                .unwrap_err()
                .contains("not a shared library")
        );

        let garbage = [0x41u8; 20];
        assert!(
            validate_elf_header(&garbage, "x86_64")
                .unwrap_err()
                .contains("not an ELF")
        );
    }

    #[test]
    fn elf64_symbol_check_detects_exported_ladspa_descriptor_and_rejects_others() {
        // Defined global default-visibility `ladspa_descriptor` -> true.
        let valid = build_synthetic_elf64(b"ladspa_descriptor", 1, 0, 1);
        assert!(
            elf64_exports_symbol(&mut Cursor::new(&valid), valid.len() as u64, LADSPA_SYMBOL)
                .unwrap()
        );

        // Defined weak protected-visibility `ladspa_descriptor` -> true.
        let weak = build_synthetic_elf64(b"ladspa_descriptor", 2, 3, 1);
        assert!(
            elf64_exports_symbol(&mut Cursor::new(&weak), weak.len() as u64, LADSPA_SYMBOL)
                .unwrap()
        );

        // Unrelated exported symbol -> false.
        let other = build_synthetic_elf64(b"other_symbol", 1, 0, 1);
        assert!(
            !elf64_exports_symbol(&mut Cursor::new(&other), other.len() as u64, LADSPA_SYMBOL)
                .unwrap()
        );

        // Undefined (imported, shndx = 0) `ladspa_descriptor` -> false.
        let undef = build_synthetic_elf64(b"ladspa_descriptor", 1, 0, 0);
        assert!(
            !elf64_exports_symbol(&mut Cursor::new(&undef), undef.len() as u64, LADSPA_SYMBOL)
                .unwrap()
        );

        // Hidden visibility (STV_HIDDEN = 2) `ladspa_descriptor` -> false.
        let hidden = build_synthetic_elf64(b"ladspa_descriptor", 1, 2, 1);
        assert!(
            !elf64_exports_symbol(
                &mut Cursor::new(&hidden),
                hidden.len() as u64,
                LADSPA_SYMBOL
            )
            .unwrap()
        );

        // Local binding (STB_LOCAL = 0) `ladspa_descriptor` -> false.
        let local = build_synthetic_elf64(b"ladspa_descriptor", 0, 0, 1);
        assert!(
            !elf64_exports_symbol(&mut Cursor::new(&local), local.len() as u64, LADSPA_SYMBOL)
                .unwrap()
        );

        // Truncated ELF64 -> clean Err, no panic.
        let truncated = &valid[..32];
        assert!(
            elf64_exports_symbol(
                &mut Cursor::new(truncated),
                truncated.len() as u64,
                LADSPA_SYMBOL
            )
            .is_err()
        );
    }

    #[test]
    fn macho_export_trie_lookup_finds_exact_symbol_and_handles_malformed_tries() {
        // Minimal valid trie:
        // root (off 0): terminal_size=0, child_count=1, edge="_ladspa_descriptor\0", child_off=22
        // child (off 22): terminal_size=2, payload=[0x00, 0x10], child_count=0
        let mut trie = vec![0u8, 1];
        trie.extend_from_slice(b"_ladspa_descriptor\0");
        let child_off = (trie.len() + 1) as u8;
        trie.push(child_off);
        trie.extend_from_slice(&[2, 0x00, 0x10, 0]);

        assert!(macho_trie_contains(&trie, MACHO_LADSPA_SYMBOL).unwrap());
        assert!(!macho_trie_contains(&trie, b"_ladspa_descriptor_extra").unwrap());
        assert!(!macho_trie_contains(&trie, b"_other").unwrap());

        // Cyclic trie pointing back to root must error cleanly instead of looping.
        let cyclic = [0u8, 1, b'_', 0, 0];
        assert!(macho_trie_contains(&cyclic, b"___").is_err());

        // Truncated trie must error cleanly without panicking.
        assert!(macho_trie_contains(&[5, 0x00], MACHO_LADSPA_SYMBOL).is_err());
    }
}
