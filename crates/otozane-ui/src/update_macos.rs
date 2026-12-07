//! Update helpers for macOS app bundle detection and HAL driver checks.
//!
//! In Otozane 1.0, in-app macOS updates are disabled. Version checks and
//! release notes remain active, and updates direct the user to download the
//! latest DMG from the GitHub release page and replace `Otozane.app` manually.
//! `driver_state()` remains active so `Settings -> Virtual microphone` detects
//! when a manually upgraded app ships a newer HAL driver.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const BUNDLE_ID: &str = "io.github.binido.otozane";
#[allow(dead_code)]
const MANUAL_UPDATE_ERROR: &str = "In-app updates are disabled in Otozane 1.0. Download the latest DMG from the GitHub release page, replace Otozane.app, and reopen Otozane.";

/// The installed app, as detected from the running executable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bundle {
    app: PathBuf,
    version: String,
}

impl Bundle {
    /// `/Applications/Otozane.app`.
    #[cfg(test)]
    pub fn app(&self) -> &Path {
        &self.app
    }

    /// `CFBundleShortVersionString` of the installed app.
    #[cfg(test)]
    pub fn version(&self) -> &str {
        &self.version
    }
}

/// Where this process runs from, when it can replace its own app bundle.
///
/// Unsupported installations get a reason the Updates section can show next
/// to a link to the release page.
pub fn detect() -> Result<Bundle, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Could not find the app: {e}"))?;
    detect_in(&exe)
}

/// [`detect`] for an explicit executable, so tests stay out of `/Applications`.
pub fn detect_in(exe: &Path) -> Result<Bundle, String> {
    let macos = exe
        .parent()
        .ok_or("Otozane is not running from an app bundle.")?;
    let contents = macos
        .parent()
        .ok_or("Otozane is not running from an app bundle.")?;
    let app = contents
        .parent()
        .ok_or("Otozane is not running from an app bundle.")?;
    if macos.file_name() != Some(OsStr::new("MacOS"))
        || contents.file_name() != Some(OsStr::new("Contents"))
        || app.extension() != Some(OsStr::new("app"))
    {
        return Err(
            "Otozane is not running from an app bundle. In-app updates need Otozane.app.".into(),
        );
    }
    // Gatekeeper runs a quarantined app from a read-only, throwaway copy.
    if app.to_string_lossy().contains("/AppTranslocation/") {
        return Err(
            "macOS is running Otozane from a temporary copy. Move Otozane to Applications and open it again."
                .into(),
        );
    }
    if bundle_id(app).as_deref() != Some(BUNDLE_ID) {
        return Err("This is not the Otozane app bundle.".into());
    }
    let version =
        app_version(app).ok_or("Could not read the Otozane version from the app bundle.")?;
    let parent = app
        .parent()
        .ok_or("The app has no folder to update it in.")?;
    if !dir_writable(parent) {
        return Err(format!(
            "{} is not writable. Move Otozane to Applications, or update from the release page.",
            parent.display()
        ));
    }
    Ok(Bundle {
        app: app.to_path_buf(),
        version,
    })
}

/// Release asset for a version, e.g. `otozane-v0.6.0-macos-arm64.dmg`.
///
/// Returns an error on Intel Macs: releases are Apple Silicon only.
pub fn asset_name(version: &str) -> Result<String, String> {
    asset_for(version, std::env::consts::ARCH)
}

fn asset_for(version: &str, arch: &str) -> Result<String, String> {
    let v = version.trim().strip_prefix('v').unwrap_or(version.trim());
    if version_key(v).is_none() {
        return Err(format!("Not a version: {version}"));
    }
    if arch != "aarch64" {
        return Err("In-app updates are only available for Apple Silicon.".into());
    }
    Ok(format!("otozane-v{v}-macos-arm64.dmg"))
}

/// The virtual microphone driver shipped with this app versus the installed one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DriverState {
    /// `CFBundleVersion` of the driver inside this app bundle.
    pub bundled_version: Option<String>,
    /// `CFBundleVersion` of the driver in `/Library/Audio/Plug-Ins/HAL`.
    pub installed_version: Option<String>,
    /// The installed driver is from a different build; offer a reinstall
    /// through [`crate::driver`] after the update.
    pub needs_reinstall: bool,
}

/// Compares the bundled driver with the installed one. A missing installed
/// driver is not reported here, Settings already offers the first install.
pub fn driver_state() -> DriverState {
    compare_drivers(
        crate::driver::bundled().as_deref(),
        Some(Path::new(crate::driver::INSTALLED)),
    )
}

fn existing(path: Option<&Path>) -> Option<&Path> {
    path.filter(|p| p.is_dir())
}

fn compare_drivers(bundled: Option<&Path>, installed: Option<&Path>) -> DriverState {
    let bundled = existing(bundled);
    let installed = existing(installed);
    let executable = |p: &Path| std::fs::read(p.join("Contents/MacOS/Otozane")).ok();
    let needs_reinstall = match (bundled, installed) {
        (Some(b), Some(i)) => match (executable(b), executable(i)) {
            (Some(b), Some(i)) => b != i,
            _ => false,
        },
        _ => false,
    };
    DriverState {
        bundled_version: bundled.and_then(driver_version),
        installed_version: installed.and_then(driver_version),
        needs_reinstall,
    }
}

fn driver_version(driver: &Path) -> Option<String> {
    let text = std::fs::read_to_string(driver.join("Contents/Info.plist")).ok()?;
    plist_value(&text, "CFBundleVersion")
}

/// A validated app copy waiting for the current process to quit.
///
/// Retained so callers fail closed in Otozane 1.0.
#[derive(Debug, Default)]
#[allow(dead_code)]
pub struct Staged {
    _private: (),
}

impl Staged {
    /// Disabled in Otozane 1.0; fails closed without modifying the bundle or service.
    #[allow(dead_code)]
    pub fn restart(&mut self) -> Result<(), String> {
        Err(MANUAL_UPDATE_ERROR.into())
    }
}

/// Disabled in Otozane 1.0; fails closed without mounting, copying, or mutating files.
#[allow(dead_code)]
pub fn stage(_dmg: &Path, _bundle: &Bundle, _version: &str) -> Result<Staged, String> {
    Err(MANUAL_UPDATE_ERROR.into())
}

pub(crate) fn is_arm64(exe: &Path) -> bool {
    let Ok(out) = Command::new("/usr/bin/lipo")
        .args(["-archs"])
        .arg(exe)
        .output()
    else {
        return false;
    };
    out.status.success()
        && String::from_utf8_lossy(&out.stdout)
            .split_whitespace()
            .any(|arch| arch.starts_with("arm64"))
}

fn bundle_id(app: &Path) -> Option<String> {
    let text = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    plist_value(&text, "CFBundleIdentifier")
}

fn app_version(app: &Path) -> Option<String> {
    let text = std::fs::read_to_string(app.join("Contents/Info.plist")).ok()?;
    plist_value(&text, "CFBundleShortVersionString")
}

/// Reads a `<key>NAME</key><string>VALUE</string>` pair from an XML plist.
/// Info.plist values used here are plain strings, a full parser is not needed.
pub(crate) fn plist_value(text: &str, key: &str) -> Option<String> {
    let open = format!("<key>{key}</key>");
    let rest = &text[text.find(&open)? + open.len()..];
    let start = rest.find("<string>")? + "<string>".len();
    let end = start + rest[start..].find("</string>")?;
    Some(rest[start..end].trim().to_string())
}

fn version_key(version: &str) -> Option<[u64; 3]> {
    let version = version.trim().strip_prefix('v').unwrap_or(version.trim());
    let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
    let a = parts.next()??;
    let b = parts.next()??;
    let c = parts.next()??;
    parts.next().is_none().then_some([a, b, c])
}

/// Whether this user can create a file in `dir`. A temporary probe is the
/// only reliable check: ownership and group write rules differ per machine.
fn dir_writable(dir: &Path) -> bool {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let probe = dir.join(format!(".otozane-update-{}-{nanos}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

pub fn take_failure() -> Option<String> {
    take_failure_in(&crate::update::staging_dir())
}

fn take_failure_in(updates: &Path) -> Option<String> {
    let path = updates.join("last-update-error");
    if !path.is_file() {
        return None;
    }
    let consumed = tempfile::NamedTempFile::new_in(updates).ok()?;
    std::fs::rename(path, consumed.path()).ok()?;
    let reason = std::fs::read_to_string(consumed.path()).ok()?;
    Some(format!(
        "{reason} See {} for details.",
        updates.join("last-update.log").display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::os::unix::fs::PermissionsExt;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(tag: &str) -> Result<Self, String> {
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or_default();
            let path = std::env::temp_dir().join(format!("{tag}-{}-{nanos}", std::process::id()));
            fs::create_dir(&path)
                .map_err(|e| format!("Could not create a temporary folder: {e}"))?;
            Ok(Self(path))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn app_fixture(root: &Path, version: &str) -> PathBuf {
        let app = root.join("Otozane.app");
        fs::create_dir_all(app.join("Contents/MacOS")).unwrap();
        fs::write(
            app.join("Contents/Info.plist"),
            format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>{BUNDLE_ID}</string>
<key>CFBundleExecutable</key><string>otozane</string>
<key>CFBundleShortVersionString</key><string>{version}</string>
</dict></plist>
"#
            ),
        )
        .unwrap();
        // A real Mach-O, so codesign and lipo have something to work with.
        for executable in ["otozane", "otozaned"] {
            fs::copy("/bin/echo", app.join("Contents/MacOS").join(executable)).unwrap();
        }
        app
    }

    fn executable(app: &Path) -> PathBuf {
        app.join("Contents/MacOS/otozane")
    }

    #[test]
    fn versions_are_three_numbers_and_ordered() {
        assert_eq!(version_key("v0.6.0"), Some([0, 6, 0]));
        assert_eq!(version_key(" 1.2.10 "), Some([1, 2, 10]));
        assert!(version_key("1.2").is_none());
        assert!(version_key("1.2.3.4").is_none());
        assert!(version_key("1.2.x").is_none());
        assert!(version_key("1.2.10").unwrap() > version_key("1.2.9").unwrap());
    }

    #[test]
    fn plist_reads_only_string_values() {
        let text = "<key>CFBundleVersion</key><string>0.6.0</string>";
        assert_eq!(
            plist_value(text, "CFBundleVersion").as_deref(),
            Some("0.6.0")
        );
        assert_eq!(plist_value(text, "Missing"), None);
    }

    #[test]
    fn asset_name_follows_the_release() {
        assert_eq!(
            asset_for("v0.6.0", "aarch64").unwrap(),
            "otozane-v0.6.0-macos-arm64.dmg"
        );
        assert!(asset_for("0.6", "aarch64").is_err());
        assert!(asset_for("0.6.0", "x86_64").is_err());
    }

    #[test]
    fn detects_a_bundle_only_where_it_can_be_replaced() {
        let root = TempDir::new("otozane-detect").unwrap();
        let app = app_fixture(root.path(), "0.5.0");
        let bundle = detect_in(&executable(&app)).unwrap();
        assert_eq!(bundle.app(), app);
        assert_eq!(bundle.version(), "0.5.0");

        let loose = root.path().join("otozane");
        fs::write(&loose, "").unwrap();
        assert!(detect_in(&loose).is_err());

        let translated = app_fixture(&root.path().join("AppTranslocation/x"), "0.5.0");
        let err = detect_in(&executable(&translated)).unwrap_err();
        assert!(err.contains("temporary"), "{err}");

        let locked = root.path().join("locked");
        let locked_app = app_fixture(&locked, "0.5.0");
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
        let err = detect_in(&executable(&locked_app)).unwrap_err();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(err.contains("not writable"), "{err}");
    }

    #[test]
    fn driver_difference_is_reported_for_another_build() {
        let root = TempDir::new("otozane-driver").unwrap();
        let bundled = root.path().join("bundled.driver");
        let installed = root.path().join("installed.driver");
        for (dir, version, body) in [(&bundled, "0.6.0", "new"), (&installed, "0.5.0", "old")] {
            fs::create_dir_all(dir.join("Contents/MacOS")).unwrap();
            fs::write(
                dir.join("Contents/Info.plist"),
                format!("<key>CFBundleVersion</key><string>{version}</string>"),
            )
            .unwrap();
            fs::write(dir.join("Contents/MacOS/Otozane"), body).unwrap();
        }
        let state = compare_drivers(Some(&bundled), Some(&installed));
        assert_eq!(state.bundled_version.as_deref(), Some("0.6.0"));
        assert_eq!(state.installed_version.as_deref(), Some("0.5.0"));
        assert!(state.needs_reinstall);

        let same = compare_drivers(Some(&bundled), Some(&bundled));
        assert!(!same.needs_reinstall);
        let missing = compare_drivers(Some(&bundled), Some(&root.path().join("absent")));
        assert!(!missing.needs_reinstall);
        assert_eq!(missing.installed_version, None);
    }

    #[test]
    fn stage_and_restart_fail_closed_in_1_0() {
        let root = TempDir::new("otozane-fail-closed").unwrap();
        let target = app_fixture(root.path(), "0.5.0");
        let bundle = detect_in(&executable(&target)).unwrap();
        let dmg = root.path().join("otozane-v0.6.0-macos-arm64.dmg");
        fs::write(&dmg, b"fake dmg").unwrap();

        let err = stage(&dmg, &bundle, "0.6.0").unwrap_err();
        assert!(err.contains("disabled"), "{err}");
        assert_eq!(app_version(&target).as_deref(), Some("0.5.0"));

        let mut staged = Staged::default();
        let err = staged.restart().unwrap_err();
        assert!(err.contains("disabled"), "{err}");
    }
}
