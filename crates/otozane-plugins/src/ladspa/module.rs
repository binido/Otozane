//! Native LADSPA shared library validation, loading, and descriptor lookup.

use super::ffi::{LadspaDescriptor, LadspaDescriptorFn};
use std::collections::HashMap;
use std::ffi::c_ulong;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

const MAX_DESCRIPTORS: c_ulong = 4096;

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

        // SAFETY: native plugin loading is isolated in the scan helper during discovery.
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
    use crate::vst3::macho::{Arch, check_file};
    if !path.is_file() {
        return Err("expected a macOS LADSPA shared library file".into());
    }
    check_file(path, Arch::host().ok_or("unsupported macOS architecture")?)
}

#[cfg(target_os = "linux")]
pub(super) fn validate_binary(path: &Path) -> Result<(), String> {
    use std::io::Read;
    if !path.is_file() {
        return Err("expected a Linux LADSPA shared library file".into());
    }
    let mut header = [0; 20];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|e| format!("LADSPA ELF header: {e}"))?;
    validate_elf_header(&header, std::env::consts::ARCH)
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

#[cfg(test)]
mod tests {
    use super::*;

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
}
