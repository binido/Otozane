use clap_sys::entry::clap_plugin_entry;
use clap_sys::factory::plugin_factory::{CLAP_PLUGIN_FACTORY_ID, clap_plugin_factory};
use clap_sys::host::clap_host;
use clap_sys::plugin::{clap_plugin, clap_plugin_descriptor};
use clap_sys::plugin_features::{CLAP_PLUGIN_FEATURE_AUDIO_EFFECT, CLAP_PLUGIN_FEATURE_INSTRUMENT};
use clap_sys::version::clap_version_is_compatible;
use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::ffi::{CStr, CString};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

pub(super) struct Module {
    factory: NonNull<clap_plugin_factory>,
    deinit: unsafe extern "C" fn(),
    _library: libloading::os::unix::Library,
}

thread_local! {
    static MODULES: RefCell<HashMap<PathBuf, Weak<Module>>> = RefCell::default();
}

impl Module {
    pub(super) fn load(path: &Path) -> Result<Rc<Self>, String> {
        if !path.exists() {
            return Err(format!("{} does not exist", path.display()));
        }
        let path = path
            .canonicalize()
            .map_err(|e| format!("{}: {e}", path.display()))?;
        if let Some(module) =
            MODULES.with_borrow(|modules| modules.get(&path).and_then(Weak::upgrade))
        {
            return Ok(module);
        }
        let module = Rc::new(Self::open(&path)?);
        MODULES.with_borrow_mut(|modules| {
            modules.retain(|_, module| module.strong_count() > 0);
            modules.insert(path, Rc::downgrade(&module));
        });
        Ok(module)
    }

    fn open(path: &Path) -> Result<Self, String> {
        use libloading::os::unix::{Library, RTLD_LOCAL, RTLD_NOW};
        let binary = binary_path(path)?;
        let name = CString::new(path.as_os_str().as_bytes()).map_err(|e| e.to_string())?;
        #[cfg(target_os = "macos")]
        let flags = RTLD_NOW | RTLD_LOCAL | libc::RTLD_FIRST;
        #[cfg(not(target_os = "macos"))]
        let flags = RTLD_NOW | RTLD_LOCAL;
        // SAFETY: this is a native effect selected by the user or loaded in a scan helper.
        let library = unsafe { Library::open(Some(&binary), flags) }
            .map_err(|e| format!("cannot load {}: {e}", binary.display()))?;
        // SAFETY: the CLAP ABI exports a static entry under this exact symbol.
        let entry = unsafe { library.get::<*const clap_plugin_entry>(b"clap_entry\0") }
            .map_err(|_| "missing clap_entry")?;
        // SAFETY: the entry belongs to the loaded library and is only read here.
        let entry = unsafe { entry.as_ref() }.ok_or("null clap_entry")?;
        if !clap_version_is_compatible(entry.clap_version) {
            return Err("unsupported CLAP ABI version".into());
        }
        let init = entry.init.ok_or("missing CLAP entry init")?;
        let deinit = entry.deinit.ok_or("missing CLAP entry deinit")?;
        let get_factory = entry.get_factory.ok_or("missing CLAP entry get_factory")?;
        // SAFETY: the C string is valid for this synchronous init call.
        if !unsafe { init(name.as_ptr()) } {
            return Err("CLAP module initialization failed".into());
        }
        // SAFETY: init succeeded and the factory ID is the official NUL-terminated constant.
        let factory = unsafe { get_factory(CLAP_PLUGIN_FACTORY_ID.as_ptr()) };
        let Some(factory) = NonNull::new(factory.cast_mut().cast::<clap_plugin_factory>()) else {
            // SAFETY: balance the successful init before unloading.
            unsafe { deinit() };
            return Err("CLAP plugin factory is missing".into());
        };
        Ok(Self {
            factory,
            deinit,
            _library: library,
        })
    }

    pub(super) fn descriptors(&self) -> Result<Vec<Descriptor>, String> {
        let ptr = self.factory.as_ptr();
        // SAFETY: the factory lives until the module is deinitialized.
        let factory = unsafe { self.factory.as_ref() };
        let count = factory
            .get_plugin_count
            .ok_or("missing CLAP descriptor count")?;
        let get = factory
            .get_plugin_descriptor
            .ok_or("missing CLAP descriptor getter")?;
        // SAFETY: the initialized factory remains valid for these calls.
        let count = unsafe { count(ptr) };
        if count > 4096 {
            return Err("CLAP module contains too many descriptors".into());
        }
        let mut descriptors = Vec::new();
        let mut seen = HashSet::new();
        for index in 0..count {
            // SAFETY: index is in range and the descriptor lives with the factory.
            let Some(descriptor) = (unsafe { get(ptr, index).as_ref() }) else {
                continue;
            };
            if !clap_version_is_compatible(descriptor.clap_version)
                // SAFETY: feature pointers are a NUL-terminated array of C strings by contract.
                || !unsafe { is_audio_effect(descriptor) }
            {
                continue;
            }
            // SAFETY: descriptor strings are C strings owned by the loaded module.
            let (id, name, vendor) = unsafe {
                (
                    read_string(descriptor.id),
                    read_string(descriptor.name),
                    read_string(descriptor.vendor),
                )
            };
            let Some(id) = id
                .filter(|id| !id.is_empty())
                .and_then(|id| CString::new(id).ok())
            else {
                continue;
            };
            if !seen.insert(id.clone()) {
                return Err("CLAP module repeats an audio-effect descriptor ID".into());
            }
            let name = name
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| id.to_string_lossy().into_owned());
            descriptors.push(Descriptor {
                id,
                name,
                vendor: vendor.unwrap_or_default(),
            });
        }
        Ok(descriptors)
    }

    pub(super) fn create(
        &self,
        host: &clap_host,
        id: &CStr,
    ) -> Result<NonNull<clap_plugin>, String> {
        // SAFETY: the module owns the factory and the caller keeps host alive until destroy.
        let create = unsafe { self.factory.as_ref() }
            .create_plugin
            .ok_or("missing CLAP factory create_plugin")?;
        let plugin = unsafe { create(self.factory.as_ptr(), host, id.as_ptr()) };
        NonNull::new(plugin.cast_mut())
            .ok_or_else(|| format!("could not create CLAP descriptor {}", id.to_string_lossy()))
    }
}

impl Drop for Module {
    fn drop(&mut self) {
        // SAFETY: all instances hold a module reference. Deinit runs before dlclose.
        unsafe { (self.deinit)() };
    }
}

pub(super) struct Descriptor {
    pub id: CString,
    pub name: String,
    pub vendor: String,
}

unsafe fn read_string(ptr: *const std::ffi::c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the caller passes a non-null CLAP descriptor string.
    unsafe { CStr::from_ptr(ptr) }
        .to_str()
        .ok()
        .map(str::to_owned)
}

unsafe fn is_audio_effect(descriptor: &clap_plugin_descriptor) -> bool {
    if descriptor.features.is_null() {
        return false;
    }
    let mut effect = false;
    for index in 0..128 {
        // SAFETY: the ABI promises readable feature pointers up to the null terminator.
        let feature = unsafe { *descriptor.features.add(index) };
        if feature.is_null() {
            return effect;
        }
        let feature = unsafe { CStr::from_ptr(feature) };
        if feature == CLAP_PLUGIN_FEATURE_INSTRUMENT {
            return false;
        }
        effect |= feature == CLAP_PLUGIN_FEATURE_AUDIO_EFFECT;
    }
    false
}

#[cfg(target_os = "macos")]
fn binary_path(path: &Path) -> Result<PathBuf, String> {
    use crate::vst3::macho::{Arch, check_file};
    let binary = crate::vst3::clap_binary_path(path)?;
    check_file(
        &binary,
        Arch::host().ok_or("unsupported macOS architecture")?,
    )?;
    Ok(binary)
}

#[cfg(target_os = "linux")]
fn binary_path(path: &Path) -> Result<PathBuf, String> {
    use std::io::Read;
    if !path.is_file() {
        return Err("expected a Linux .clap shared library file".into());
    }
    let mut header = [0; 20];
    std::fs::File::open(path)
        .and_then(|mut file| file.read_exact(&mut header))
        .map_err(|e| format!("CLAP ELF header: {e}"))?;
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
    Ok(path.to_path_buf())
}
