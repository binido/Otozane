//! Native LV2 shared library validation, loading, and descriptor lookup.

use super::ffi::Lv2Descriptor;
use std::collections::HashMap;
use std::ffi::CStr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, Weak};

type Lv2DescriptorFn = unsafe extern "C" fn(index: u32) -> *const Lv2Descriptor;

pub(super) struct Module {
    descriptor_fn: Lv2DescriptorFn,
    _library: libloading::os::unix::Library,
}

// SAFETY: `Library` and `Lv2DescriptorFn` are immutable after `dlopen`; LV2 descriptors are static.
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
        // SAFETY: LV2 modules export `lv2_descriptor` with the standard C signature.
        let sym = unsafe { library.get::<Lv2DescriptorFn>(b"lv2_descriptor\0") }
            .map_err(|_| format!("{}: missing lv2_descriptor symbol", binary.display()))?;
        let descriptor_fn = *sym;
        Ok(Self {
            descriptor_fn,
            _library: library,
        })
    }

    pub(super) fn find_descriptor(&self, uri: &str) -> Result<*const Lv2Descriptor, String> {
        for index in 0..4096 {
            // SAFETY: `lv2_descriptor` returns either a static descriptor or null at end of list.
            let desc_ptr = unsafe { (self.descriptor_fn)(index) };
            let Some(desc) = (unsafe { desc_ptr.as_ref() }) else {
                break;
            };
            if desc.uri.is_null() {
                continue;
            }
            // SAFETY: LV2 descriptor URI is a NUL-terminated C string owned by the module.
            let Ok(desc_uri) = unsafe { CStr::from_ptr(desc.uri) }.to_str() else {
                continue;
            };
            if desc_uri == uri {
                return Ok(desc_ptr);
            }
        }
        Err(format!("LV2 descriptor '{uri}' not found in binary"))
    }
}

#[cfg(target_os = "macos")]
fn validate_binary(path: &Path) -> Result<(), String> {
    use crate::vst3::macho::{Arch, check_file};
    check_file(path, Arch::host().ok_or("unsupported macOS architecture")?)
}

#[cfg(target_os = "linux")]
fn validate_binary(path: &Path) -> Result<(), String> {
    use std::io::Read;
    if !path.is_file() {
        return Err("expected a Linux LV2 shared library file".into());
    }
    let mut header = [0; 20];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|e| format!("LV2 ELF header: {e}"))?;
    if &header[..6] != b"\x7fELF\x02\x01" || header[6] != 1 || header[16..18] != [3, 0] {
        return Err("expected a 64-bit little-endian ELF shared library".into());
    }
    let machine = u16::from_le_bytes([header[18], header[19]]);
    let expected = match std::env::consts::ARCH {
        "x86_64" => 62,
        "aarch64" => 183,
        _ => return Err("unsupported Linux architecture".into()),
    };
    if machine != expected {
        return Err(format!(
            "wrong architecture: ELF machine {machine}, expected {expected}"
        ));
    }
    Ok(())
}
