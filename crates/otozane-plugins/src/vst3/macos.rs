//! macOS bundle layout (`Contents/MacOS/<CFBundleExecutable>`) and `bundleEntry`/`bundleExit`.

use super::IPluginFactory;
use super::macho::{self, Arch};
use std::ffi::{OsString, c_void};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use vst3::ComPtr;

type CFTypeRef = *const c_void;
type CFURLRef = *const c_void;
type CFBundleRef = *mut c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFURLCreateFromFileSystemRepresentation(
        allocator: CFTypeRef,
        buffer: *const u8,
        len: isize,
        is_directory: u8,
    ) -> CFURLRef;
    fn CFURLGetFileSystemRepresentation(
        url: CFURLRef,
        resolve_against_base: u8,
        buffer: *mut u8,
        max_len: isize,
    ) -> u8;
    fn CFBundleCreate(allocator: CFTypeRef, url: CFURLRef) -> CFBundleRef;
    fn CFBundleCopyExecutableURL(bundle: CFBundleRef) -> CFURLRef;
    fn CFRelease(cf: CFTypeRef);
}

/// An owned CoreFoundation bundle reference.
struct Bundle(CFBundleRef);

impl Bundle {
    fn create(path: &Path) -> Option<Bundle> {
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: the buffer outlives the call and the URL is released once.
        unsafe {
            let url = CFURLCreateFromFileSystemRepresentation(
                std::ptr::null(),
                bytes.as_ptr(),
                bytes.len() as isize,
                1,
            );
            if url.is_null() {
                return None;
            }
            let bundle = CFBundleCreate(std::ptr::null(), url);
            CFRelease(url);
            (!bundle.is_null()).then(|| Bundle(bundle))
        }
    }

    /// Executable named by `CFBundleExecutable`, or `None` when it does not exist.
    fn executable(&self) -> Option<PathBuf> {
        // SAFETY: the URL is released once and CF NUL-terminates the buffer.
        unsafe {
            let url = CFBundleCopyExecutableURL(self.0);
            if url.is_null() {
                return None;
            }
            let mut buf = vec![0u8; libc::PATH_MAX as usize + 1];
            let ok = CFURLGetFileSystemRepresentation(url, 1, buf.as_mut_ptr(), buf.len() as isize);
            CFRelease(url);
            if ok == 0 {
                return None;
            }
            buf.truncate(buf.iter().position(|&b| b == 0)?);
            Some(PathBuf::from(OsString::from_vec(buf)))
        }
    }
}

impl Drop for Bundle {
    fn drop(&mut self) {
        // SAFETY: the reference came from CFBundleCreate and is released once.
        unsafe { CFRelease(self.0) };
    }
}

/// Executable of a VST3 bundle, checked to lie inside its `Contents/MacOS`.
pub fn binary_path(bundle: &Path) -> Result<PathBuf, String> {
    resolve(bundle, "VST3").map(|(_, exe)| exe)
}

pub(crate) fn clap_binary_path(bundle: &Path) -> Result<PathBuf, String> {
    resolve(bundle, "CLAP").map(|(_, exe)| exe)
}

pub(crate) fn au_binary_path(bundle: &Path) -> Result<PathBuf, String> {
    resolve(bundle, "AU").map(|(_, exe)| exe)
}

fn resolve(bundle: &Path, format: &str) -> Result<(Bundle, PathBuf), String> {
    if !bundle.is_dir() {
        return Err(if bundle.exists() {
            format!("not a {format} bundle: expected a directory with Contents/MacOS")
        } else {
            format!("{} does not exist", bundle.display())
        });
    }
    let macos = bundle.join("Contents/MacOS");
    if !macos.is_dir() {
        return Err(format!(
            "not a macOS {format} bundle: missing {}",
            macos.display()
        ));
    }
    let cf = Bundle::create(bundle).ok_or("not a valid macOS bundle")?;
    let exe = cf.executable().ok_or_else(|| {
        format!(
            "bundle has no executable in {}; check CFBundleExecutable in Contents/Info.plist",
            macos.display()
        )
    })?;
    let outside = || {
        format!(
            "bundle executable {} is not a file inside {}",
            exe.display(),
            macos.display()
        )
    };
    let canonical_bundle = bundle.canonicalize().map_err(|_| outside())?;
    let canonical_macos = macos.canonicalize().map_err(|_| outside())?;
    let canonical_exe = exe.canonicalize().map_err(|_| outside())?;
    if canonical_macos == canonical_bundle
        || !canonical_macos.starts_with(&canonical_bundle)
        || !canonical_exe.starts_with(&canonical_macos)
        || !canonical_exe.is_file()
    {
        return Err(outside());
    }
    Ok((cf, canonical_exe))
}

type Entry = unsafe extern "C" fn(CFBundleRef) -> bool;
type Exit = unsafe extern "C" fn() -> bool;

/// An opened plugin bundle after a successful `bundleEntry`.
///
/// Drop calls `bundleExit`, then closes the executable, then releases the
/// bundle that `bundleEntry` received. Keep the field order.
pub struct Library {
    exit: Option<Exit>,
    lib: libloading::os::unix::Library,
    _bundle: Bundle,
}

impl Library {
    pub fn open(path: &Path) -> Result<Library, String> {
        let (bundle, exe) = resolve(path, "VST3")?;
        let host = Arch::host().ok_or("VST3 hosting is not supported on this CPU")?;
        macho::check_file(&exe, host)?;
        // SAFETY: loading a plugin runs its initializers. This is the
        // documented risk of hosting native plugins.
        let lib = unsafe {
            libloading::os::unix::Library::open(
                Some(&exe),
                libloading::os::unix::RTLD_NOW
                    | libloading::os::unix::RTLD_LOCAL
                    | libc::RTLD_FIRST,
            )
        }
        .map_err(|e| format!("cannot load {}: {e}", exe.display()))?;
        // SAFETY: the SDK exports these signatures. Older SDKs use the capitalized names.
        let (entry, exit) = unsafe {
            let entry = [b"bundleEntry\0".as_slice(), b"BundleEntry\0"]
                .into_iter()
                .find_map(|n| lib.get::<Entry>(n).ok().map(|s| *s));
            let exit = [b"bundleExit\0".as_slice(), b"BundleExit\0"]
                .into_iter()
                .find_map(|n| lib.get::<Exit>(n).ok().map(|s| *s));
            (entry, exit)
        };
        let Some(entry) = entry else {
            // An exit without an entry would unbalance the plugin's module reference count.
            return Ok(Library {
                exit: None,
                lib,
                _bundle: bundle,
            });
        };
        // SAFETY: the bundle reference stays alive until after bundleExit.
        if !unsafe { entry(bundle.0) } {
            return Err("bundleEntry failed".into());
        }
        Ok(Library {
            exit,
            lib,
            _bundle: bundle,
        })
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
            // SAFETY: bundleEntry succeeded and the module released the factory first.
            unsafe { exit() };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundle(dir: &Path, plist_exe: Option<&str>, files: &[&str]) -> PathBuf {
        let b = dir.join("Fake.vst3");
        std::fs::create_dir_all(b.join("Contents/MacOS")).unwrap();
        if let Some(exe) = plist_exe {
            std::fs::write(
                b.join("Contents/Info.plist"),
                format!(
                    r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>{exe}</string>
<key>CFBundlePackageType</key><string>BNDL</string>
</dict></plist>"#
                ),
            )
            .unwrap();
        }
        for f in files {
            std::fs::write(b.join(f), b"not mach-o").unwrap();
        }
        b
    }

    #[test]
    fn executable_comes_from_the_info_plist() {
        let dir = tempfile::tempdir().unwrap();
        let b = bundle(dir.path(), Some("Engine"), &["Contents/MacOS/Engine"]);
        let exe = binary_path(&b).unwrap();
        assert_eq!(exe.file_name().unwrap(), "Engine");
    }

    #[test]
    fn bundle_without_info_plist_resolves_stem_executable() {
        let dir = tempfile::tempdir().unwrap();
        let b = bundle(dir.path(), None, &["Contents/MacOS/Fake"]);
        let exe = binary_path(&b).unwrap();
        assert_eq!(exe.file_name().unwrap(), "Fake");
    }

    #[test]
    fn missing_executable_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let b = bundle(dir.path(), Some("Engine"), &[]);
        let e = Library::open(&b).err().unwrap();
        assert!(
            e.contains("no executable") && e.contains("CFBundleExecutable"),
            "{e}"
        );
    }

    #[test]
    fn non_macos_bundle_reports_missing_macos_dir() {
        let dir = tempfile::tempdir().unwrap();
        let b = dir.path().join("Linux.vst3");
        std::fs::create_dir_all(b.join("Contents/x86_64-linux")).unwrap();
        std::fs::write(b.join("Contents/x86_64-linux/Linux.so"), b"\x7fELF").unwrap();
        let e = Library::open(&b).err().unwrap();
        assert!(
            e.contains("not a macOS VST3 bundle") && e.contains("Contents/MacOS"),
            "{e}"
        );
    }

    #[test]
    fn symlink_outside_the_bundle_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("Outside");
        std::fs::write(&outside, b"x").unwrap();
        let b = bundle(dir.path(), Some("Engine"), &[]);
        std::os::unix::fs::symlink(&outside, b.join("Contents/MacOS/Engine")).unwrap();
        let e = binary_path(&b).unwrap_err();
        assert!(e.contains("is not a file inside"), "{e}");
    }

    #[test]
    fn executable_directory_symlink_outside_the_bundle_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("Outside");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("Engine"), b"fixture").unwrap();
        let b = bundle(dir.path(), Some("Engine"), &[]);
        let macos = b.join("Contents/MacOS");
        std::fs::remove_dir(&macos).unwrap();
        std::os::unix::fs::symlink(&outside, &macos).unwrap();

        let e = binary_path(&b).unwrap_err();
        assert!(e.contains("is not a file inside"), "{e}");
    }

    #[test]
    fn executable_outside_the_bundle_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("Outside"), b"x").unwrap();
        let b = bundle(dir.path(), Some("../../../Outside"), &[]);
        assert!(binary_path(&b).is_err());
    }

    #[test]
    fn missing_bundle_returns_none_without_releasing_null() {
        let dir = tempfile::tempdir().unwrap();
        assert!(Bundle::create(&dir.path().join("Missing.clap")).is_none());
    }

    #[test]
    fn bare_files_and_non_mach_o_executables_are_rejected_before_loading() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("Plain.vst3");
        std::fs::write(&file, b"x").unwrap();
        let e = Library::open(&file).err().unwrap();
        assert!(e.contains("not a VST3 bundle"), "{e}");
        let b = bundle(dir.path(), Some("Engine"), &["Contents/MacOS/Engine"]);
        let e = Library::open(&b).err().unwrap();
        assert!(e.contains("not a Mach-O executable"), "{e}");
    }
}
