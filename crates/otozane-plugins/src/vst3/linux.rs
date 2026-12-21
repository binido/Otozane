//! Linux bundle layout (`Contents/<arch>-linux/<name>.so`) and module entry points.

use super::IPluginFactory;
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use vst3::ComPtr;

/// Path of the shared object inside a bundle (or the path itself for a bare `.so`).
pub fn binary_path(bundle: &Path) -> PathBuf {
    if bundle.is_file() {
        return bundle.to_path_buf();
    }
    let stem = bundle.file_stem().unwrap_or_default();
    bundle
        .join("Contents")
        .join(format!("{}-linux", std::env::consts::ARCH))
        .join(stem)
        .with_extension("so")
}

type Entry = unsafe extern "C" fn(*mut c_void) -> bool;
type Exit = unsafe extern "C" fn() -> bool;

/// An opened plugin library after a successful `ModuleEntry`. Calls `ModuleExit` on drop.
pub struct Library {
    exit: Option<Exit>,
    lib: libloading::os::unix::Library,
}

impl Library {
    pub fn open(bundle: &Path) -> Result<Library, String> {
        if !bundle.exists() {
            return Err(format!("{} does not exist", bundle.display()));
        }
        let so = binary_path(bundle);
        // SAFETY: loading a plugin runs its initializers. This is the
        // documented risk of hosting native plugins.
        let lib = unsafe {
            libloading::os::unix::Library::open(
                Some(&so),
                libloading::os::unix::RTLD_NOW | libloading::os::unix::RTLD_LOCAL,
            )
        }
        .map_err(|e| format!("cannot load {}: {e}", so.display()))?;
        let raw = lib.into_raw();
        // SAFETY: `raw` came from dlopen above, rewrapping keeps ownership.
        let lib = unsafe { libloading::os::unix::Library::from_raw(raw) };
        let (entry, exit) = unsafe {
            let entry = lib.get::<Entry>(b"ModuleEntry\0").ok().map(|s| *s);
            let exit = lib.get::<Exit>(b"ModuleExit\0").ok().map(|s| *s);
            (entry, exit)
        };
        let Some(entry) = entry else {
            // An exit without an entry would unbalance the plugin's module reference count.
            return Ok(Library { exit: None, lib });
        };
        // SAFETY: Linux ModuleEntry receives the dlopen handle.
        if !unsafe { entry(raw) } {
            return Err("ModuleEntry failed".into());
        }
        Ok(Library { exit, lib })
    }

    pub fn factory(&self) -> Result<ComPtr<IPluginFactory>, String> {
        type GetFactory = unsafe extern "C" fn() -> *mut IPluginFactory;
        unsafe {
            let get = self
                .lib
                .get::<GetFactory>(b"GetPluginFactory\0")
                .map_err(|_| "not a VST3 plugin (no GetPluginFactory)".to_string())?;
            ComPtr::from_raw(get()).ok_or_else(|| "GetPluginFactory returned null".into())
        }
    }
}

impl Drop for Library {
    fn drop(&mut self) {
        if let Some(exit) = self.exit {
            // SAFETY: ModuleEntry succeeded and the module released the factory first.
            unsafe { exit() };
        }
    }
}
