//! Installing and removing the Otozane Microphone audio driver on macOS.
//! Both need administrator rights, macOS asks for the password itself.

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub(crate) const INSTALLED: &str = "/Library/Audio/Plug-Ins/HAL/Otozane.driver";
const DRIVER_BUNDLE_ID: &str = "io.github.binido.otozane.driver";
const DRIVER_EXECUTABLE: &str = "Otozane";
const DRIVER_PACKAGE_TYPE: &str = "BNDL";

/// Result of the last install or remove, taken by the UI to show a toast.
static RESULT: Mutex<Option<Result<String, String>>> = Mutex::new(None);
/// True while an install or remove operation is running in the background.
static BUSY: AtomicBool = AtomicBool::new(false);

pub fn installed() -> bool {
    Path::new(INSTALLED).exists()
}

pub fn busy() -> bool {
    BUSY.load(Ordering::Acquire)
}

/// The driver shipped in the app bundle, next to the binaries in Contents/Resources.
pub(crate) fn bundled() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    Some(exe.parent()?.join("../Resources/Otozane.driver")).filter(|p| p.exists())
}

pub fn can_install() -> bool {
    bundled().is_some()
}

/// Validates, stages, and installs or reinstalls the bundled driver in the background.
pub fn install() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(src) = bundled() else {
        set_result(Err("The app has no driver to install".into()));
        return;
    };
    let installed_path = PathBuf::from(INSTALLED);
    let was_installed = installed_path.exists();
    let done = if was_installed {
        "Otozane Microphone reinstalled"
    } else {
        "Otozane Microphone installed"
    };
    std::thread::spawn(move || {
        let result = match InstallPlan::new(src, installed_path) {
            Ok(plan) => match validate_driver_bundle(&plan.src) {
                Ok(()) => {
                    let cmd = install_script(&plan, &InstallTools::system());
                    run_privileged(&cmd, done)
                }
                Err(e) => Err(if was_installed {
                    format!("{e} The previous driver was left in place.")
                } else {
                    e
                }),
            },
            Err(e) => Err(e),
        };
        set_result(result);
    });
}

/// Removes the driver in the background.
pub fn remove() {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    let cmd = format!(
        "/bin/rm -rf {} && /usr/bin/killall coreaudiod",
        shell_quote(INSTALLED)
    );
    std::thread::spawn(move || {
        let result = run_privileged(&cmd, "Otozane Microphone removed");
        set_result(result);
    });
}

/// Takes the outcome of a finished install or remove.
pub fn take_result() -> Option<Result<String, String>> {
    RESULT.lock().unwrap().take()
}

fn set_result(result: Result<String, String>) {
    *RESULT.lock().unwrap() = Some(result);
    BUSY.store(false, Ordering::Release);
}

#[derive(Clone, Debug)]
struct InstallPlan {
    src: PathBuf,
    hal_dir: PathBuf,
    installed: PathBuf,
    stage_parent: PathBuf,
}

impl InstallPlan {
    fn new(src: PathBuf, installed: PathBuf) -> Result<Self, String> {
        let hal_dir = installed
            .parent()
            .ok_or("Invalid driver installation path.")?
            .to_path_buf();
        let stage_parent = hal_dir
            .parent()
            .ok_or("Invalid HAL plug-ins parent directory.")?
            .to_path_buf();
        for path in [&src, &hal_dir, &installed, &stage_parent] {
            if path.to_string_lossy().contains('\0') {
                return Err("Driver path contains an invalid NUL byte.".into());
            }
        }
        Ok(Self {
            src,
            hal_dir,
            installed,
            stage_parent,
        })
    }
}

#[derive(Clone, Debug)]
struct InstallTools {
    copy_cmd: String,
    verify_cmd: String,
    move_cmd: String,
    restart_cmd: String,
}

impl InstallTools {
    fn system() -> Self {
        Self {
            copy_cmd: "/usr/bin/ditto --norsrc".into(),
            verify_cmd: "/usr/bin/codesign --verify --deep --strict".into(),
            move_cmd: "/bin/mv".into(),
            restart_cmd: "/usr/bin/killall coreaudiod".into(),
        }
    }
}

/// Validates the replacement driver bundle before requesting administrator rights
/// or touching any installed driver.
fn validate_driver_bundle(src: &Path) -> Result<(), String> {
    let meta = std::fs::symlink_metadata(src)
        .map_err(|e| format!("Could not inspect the bundled driver: {e}"))?;
    if !meta.file_type().is_dir() {
        return Err("The bundled driver is not a valid bundle directory.".into());
    }

    let plist_path = src.join("Contents/Info.plist");
    let plist_meta = std::fs::symlink_metadata(&plist_path)
        .map_err(|e| format!("The bundled driver is missing Info.plist: {e}"))?;
    if !plist_meta.file_type().is_file() {
        return Err("The bundled driver Info.plist is not a regular file.".into());
    }
    let plist = std::fs::read_to_string(&plist_path)
        .map_err(|e| format!("Could not read the bundled driver Info.plist: {e}"))?;

    if crate::update_macos::plist_value(&plist, "CFBundleIdentifier").as_deref()
        != Some(DRIVER_BUNDLE_ID)
    {
        return Err("The bundled driver has an unexpected bundle identifier.".into());
    }
    if crate::update_macos::plist_value(&plist, "CFBundleExecutable").as_deref()
        != Some(DRIVER_EXECUTABLE)
    {
        return Err("The bundled driver has an unexpected executable name.".into());
    }
    if crate::update_macos::plist_value(&plist, "CFBundlePackageType").as_deref()
        != Some(DRIVER_PACKAGE_TYPE)
    {
        return Err("The bundled driver has an unexpected package type.".into());
    }
    let version = crate::update_macos::plist_value(&plist, "CFBundleVersion")
        .filter(|v| !v.trim().is_empty())
        .ok_or("The bundled driver has no version in its Info.plist.")?;
    let _ = version;

    let exe_path = src.join("Contents/MacOS").join(DRIVER_EXECUTABLE);
    let exe_meta = std::fs::symlink_metadata(&exe_path)
        .map_err(|e| format!("The bundled driver is missing its executable: {e}"))?;
    if !exe_meta.file_type().is_file()
        || exe_meta.permissions().mode() & 0o111 == 0
        || !crate::update_macos::is_arm64(&exe_path)
    {
        return Err("The bundled driver has no runnable Apple Silicon executable.".into());
    }

    let out = Command::new("/usr/bin/codesign")
        .args(["--verify", "--deep", "--strict"])
        .arg(src)
        .output()
        .map_err(|e| format!("Could not verify the bundled driver signature: {e}"))?;
    if !out.status.success() {
        let detail = String::from_utf8_lossy(&out.stderr).trim().to_string();
        if detail.is_empty() {
            return Err("The bundled driver failed signature verification.".into());
        }
        return Err(format!(
            "The bundled driver failed signature verification: {detail}"
        ));
    }

    Ok(())
}

/// Builds a POSIX shell script that stages the driver outside `HAL/`, verifies
/// the staged copy, swaps it into place with rollback on swap or restart failure,
/// and removes all staging state on exit unless rollback itself failed.
fn install_script(plan: &InstallPlan, tools: &InstallTools) -> String {
    let q = |p: &Path| shell_quote(&p.to_string_lossy());
    format!(
        r#"set -u
src={src}
hal_dir={hal_dir}
installed={installed}
stage_parent={stage_parent}
/bin/mkdir -p "$hal_dir" "$stage_parent" || {{ echo "Could not prepare the HAL plug-ins directory." >&2; exit 1; }}
stage=$(/usr/bin/mktemp -d "$stage_parent/.otozane-driver-stage.XXXXXX") || {{ echo "Could not create a driver staging directory." >&2; exit 1; }}
staged="$stage/Otozane.driver"
backup="$stage/backup.driver"
failed="$stage/failed.driver"
preserve_stage=0
cleanup() {{
    if [ "$preserve_stage" -eq 0 ] && [ -n "$stage" ]; then
        /bin/rm -rf "$stage"
    fi
}}
trap cleanup EXIT

if ! {copy_cmd} "$src" "$staged" >/dev/null 2>&1; then
    if [ -e "$installed" ] || [ -L "$installed" ]; then
        echo "Could not stage the replacement driver. The previous driver was left in place." >&2
    else
        echo "Could not stage the driver." >&2
    fi
    exit 1
fi

if [ ! -f "$staged/Contents/Info.plist" ] || [ ! -x "$staged/Contents/MacOS/{exe}" ] || ! {verify_cmd} "$staged" >/dev/null 2>&1; then
    if [ -e "$installed" ] || [ -L "$installed" ]; then
        echo "The staged driver failed verification. The previous driver was left in place." >&2
    else
        echo "The staged driver failed verification." >&2
    fi
    exit 1
fi

had_previous=0
if [ -e "$installed" ] || [ -L "$installed" ]; then
    had_previous=1
    if ! {move_cmd} "$installed" "$backup" >/dev/null 2>&1; then
        echo "Could not back up the previous driver. The previous driver was left in place." >&2
        exit 1
    fi
fi

if ! {move_cmd} "$staged" "$installed" >/dev/null 2>&1; then
    if [ "$had_previous" -eq 1 ]; then
        if [ ! -e "$installed" ] && [ ! -L "$installed" ] && {move_cmd} "$backup" "$installed" >/dev/null 2>&1; then
            echo "Could not install the replacement driver. The previous driver was restored." >&2
        else
            preserve_stage=1
            echo "Could not install the replacement driver and could not restore the previous driver from $backup." >&2
        fi
    else
        /bin/rm -rf "$installed"
        echo "Could not move the staged driver into place." >&2
    fi
    exit 1
fi

if ! {restart_cmd} >/dev/null 2>&1; then
    if [ "$had_previous" -eq 1 ]; then
        if {move_cmd} "$installed" "$failed" >/dev/null 2>&1 && {move_cmd} "$backup" "$installed" >/dev/null 2>&1; then
            echo "Could not restart Core Audio. The previous driver was restored." >&2
        else
            preserve_stage=1
            echo "Could not restart Core Audio and could not restore the previous driver from $backup." >&2
        fi
    else
        /bin/rm -rf "$installed"
        echo "Could not restart Core Audio. The driver installation was rolled back." >&2
    fi
    exit 1
fi

exit 0"#,
        src = q(&plan.src),
        hal_dir = q(&plan.hal_dir),
        installed = q(&plan.installed),
        stage_parent = q(&plan.stage_parent),
        copy_cmd = tools.copy_cmd,
        verify_cmd = tools.verify_cmd,
        move_cmd = tools.move_cmd,
        restart_cmd = tools.restart_cmd,
        exe = DRIVER_EXECUTABLE,
    )
}

/// Runs `cmd` as root through AppleScript. Off the UI thread, since it waits
/// for the password dialog. coreaudiod is restarted so it loads the change,
/// all sound on the Mac pauses for a moment.
fn run_privileged(cmd: &str, done: &'static str) -> Result<String, String> {
    let script = format!(
        "do shell script \"{}\" with administrator privileges",
        applescript_string(cmd)
    );
    let out = Command::new("/usr/bin/osascript")
        .args(["-e", &script])
        .output();
    match out {
        Ok(o) if o.status.success() => Ok(done.to_string()),
        Ok(o) => Err(format_osascript_error(&String::from_utf8_lossy(&o.stderr))),
        Err(e) => Err(e.to_string()),
    }
}

fn applescript_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for ch in s.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            _ => out.push(ch),
        }
    }
    out
}

fn format_osascript_error(stderr: &str) -> String {
    let trimmed = stderr.trim();
    // -128 is the user pressing Cancel in the password dialog.
    if trimmed.contains("-128") {
        return "Cancelled".into();
    }
    if let Some((_, rest)) = trimmed.split_once("execution error:") {
        let rest = rest.trim();
        let stripped = strip_trailing_exit_code(rest);
        if !stripped.is_empty() {
            return stripped.to_string();
        }
    }
    if trimmed.is_empty() {
        "Driver operation failed.".into()
    } else {
        trimmed.to_string()
    }
}

fn strip_trailing_exit_code(s: &str) -> &str {
    if let Some(body) = s.strip_suffix(')')
        && let Some((msg, code)) = body.rsplit_once(" (")
        && !code.is_empty()
        && code
            .strip_prefix('-')
            .unwrap_or(code)
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        return msg.trim();
    }
    s
}

pub(crate) fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quotes_paths_for_the_shell() {
        assert_eq!(shell_quote("/A b/it's"), r"'/A b/it'\''s'");
    }

    #[test]
    fn escapes_applescript_strings() {
        assert_eq!(applescript_string("a\\b\"c\nd\re"), r#"a\\b\"c\nd\re"#);
    }

    #[test]
    fn formats_osascript_errors() {
        assert_eq!(
            format_osascript_error("execution error: User canceled. (-128)"),
            "Cancelled"
        );
        assert_eq!(
            format_osascript_error(
                "0:117: execution error: Could not stage the replacement driver. The previous driver was left in place. (1)"
            ),
            "Could not stage the replacement driver. The previous driver was left in place."
        );
    }
}
