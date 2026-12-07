//! Linux update backend: install detection and per-channel manual update hints.
//!
//! In Otozane 1.0, in-app installation is disabled on all Linux channels.
//! `Install::detect()` and `Install::action()` remain active so `Settings ->
//! Updates` shows channel-specific manual update instructions.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Latest release page, shown for installs the app cannot update itself.
pub const RELEASES_URL: &str = "https://github.com/binido/Otozane/releases/latest";

const ARCH_HINT: &str = "Installed from the AUR as otozane-bin. Update with your AUR \
helper, for example: yay -S otozane-bin, or paru -S otozane-bin (or makepkg -si with the \
release PKGBUILD), then restart Otozane.";
const UNKNOWN_HINT: &str = "This installation method cannot be updated from the app. Download the latest release from the GitHub release page.";

/// How this copy of Otozane was installed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Install {
    /// `/usr/bin` from the release `.deb`, updated manually with apt.
    Deb,
    /// `/usr/bin` from the release `.rpm`, updated manually with dnf or zypper.
    Rpm,
    /// pacman's `otozane-bin`; updating belongs to the user's AUR helper.
    Arch,
    /// `scripts/install.sh` into a prefix, `~/.local` by default.
    User {
        prefix: PathBuf,
    },
    Unknown,
}

/// What Settings, Updates offers for a newer release.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    /// Show the hint and a link to the release page instead of an Update button.
    Notify { asset: Option<String>, hint: String },
}

#[derive(Debug)]
pub enum Error {
    Version(String),
    Arch(String),
    #[allow(dead_code)]
    NotInstallable(String),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Version(v) => write!(f, "not a release version: {v}"),
            Error::Arch(a) => write!(f, "Otozane has no Linux build for this CPU ({a})"),
            Error::NotInstallable(what) => write!(f, "{what} cannot be updated from the app"),
        }
    }
}

impl std::error::Error for Error {}

impl Install {
    /// Detects how this binary was installed.
    pub fn detect() -> Install {
        let Ok(exe) = std::env::current_exe() else {
            return Install::Unknown;
        };
        Install::detect_at(Path::new("/"), &exe)
    }

    /// Detects the install for `exe` inside `root`, so tests can use a temporary root.
    pub fn detect_at(root: &Path, exe: &Path) -> Install {
        let in_system_bin = exe.parent() == Some(root.join("usr/bin").as_path());
        if in_system_bin {
            // A package database entry is the only proof that a system-wide
            // install belongs to a package rather than a hand-copied payload.
            if pacman_owns(root) {
                return Install::Arch;
            }
            if dpkg_owns(root, exe) {
                return Install::Deb;
            }
            if root == Path::new("/") && rpm_owns(exe) {
                return Install::Rpm;
            }
        }
        let is_bin = exe.parent().and_then(Path::file_name) == Some(OsStr::new("bin"));
        if let Some(prefix) = exe.parent().filter(|_| is_bin).and_then(Path::parent) {
            // `/usr` without a package behind it stays Unknown: writing there
            // as the user would fail halfway.
            if prefix != root && prefix != root.join("usr") && prefix.join("lib/otozane").is_dir() {
                return Install::User {
                    prefix: prefix.to_path_buf(),
                };
            }
        }
        Install::Unknown
    }

    /// Short label for Settings, Updates.
    #[allow(dead_code)]
    pub fn label(&self) -> String {
        match self {
            Install::Deb => "Debian package (apt)".to_owned(),
            Install::Rpm => "Fedora/openSUSE package (dnf or zypper)".to_owned(),
            Install::Arch => "Arch package (otozane-bin)".to_owned(),
            Install::User { prefix } => format!("User install in {}", prefix.display()),
            Install::Unknown => "Unrecognised install".to_owned(),
        }
    }

    /// Chooses the manual fallback hint for `version`.
    pub fn action(&self, version: &str) -> Result<Action, Error> {
        self.action_for(version, host_arch())
    }

    fn action_for(
        &self,
        version: &str,
        arch: Result<(&'static str, &'static str), Error>,
    ) -> Result<Action, Error> {
        let version = release_version(version)?;
        let (asset, hint) = match self {
            Install::Deb => {
                let (_, deb_arch) = arch?;
                let asset = format!("otozane_{version}-1_{deb_arch}.deb");
                let hint = format!(
                    "Stop the audio service (systemctl --user stop otozane.service, or ensure otozaned has exited), \
                     download {asset} from the GitHub release page, install it with: \
                     sudo apt install ./{asset}, then start Otozane and start the audio service afterward."
                );
                (Some(asset), hint)
            }
            Install::Rpm => {
                let (arch, _) = arch?;
                let asset = format!("otozane-{version}-1.{arch}.rpm");
                let hint = format!(
                    "Stop the audio service (systemctl --user stop otozane.service, or ensure otozaned has exited), \
                     download {asset} from the GitHub release page, install it with: \
                     sudo dnf install ./{asset} (or sudo zypper install ./{asset}), then start Otozane and start the audio service afterward."
                );
                (Some(asset), hint)
            }
            Install::Arch => (None, ARCH_HINT.to_owned()),
            Install::User { prefix } => {
                let (arch, _) = arch?;
                let asset = format!("otozane-v{version}-linux-{arch}.tar.gz");
                let quoted_prefix = shell_quote(&prefix.display().to_string());
                let hint = format!(
                    "Stop the audio service (systemctl --user stop otozane.service, or ensure otozaned has exited), \
                     download and extract {asset} from the GitHub release page, enter the extracted directory, \
                     run ./install.sh --prefix {quoted_prefix}, then start Otozane and start the audio service afterward."
                );
                (Some(asset), hint)
            }
            Install::Unknown => (None, UNKNOWN_HINT.to_owned()),
        };
        Ok(Action::Notify { asset, hint })
    }
}

fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Disabled in Otozane 1.0; fails closed without modifying the system or files.
#[allow(dead_code)]
pub fn install(install: &Install, _version: &str, _staged: &Path) -> Result<(), Error> {
    Err(Error::NotInstallable(install.label()))
}

/// Disabled in Otozane 1.0; fails closed without restarting services or processes.
#[allow(dead_code)]
pub fn restart() -> io::Result<()> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "In-app updates are disabled in Otozane 1.0.",
    ))
}

fn release_version(version: &str) -> Result<&str, Error> {
    let version = version.strip_prefix('v').unwrap_or(version);
    let mut parts = version.split('.');
    let three = (0..3).all(|_| {
        parts
            .next()
            .is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    });
    if three && parts.next().is_none() {
        Ok(version)
    } else {
        Err(Error::Version(version.to_owned()))
    }
}

fn host_arch() -> Result<(&'static str, &'static str), Error> {
    match std::env::consts::ARCH {
        "x86_64" => Ok(("x86_64", "amd64")),
        "aarch64" => Ok(("aarch64", "arm64")),
        other => Err(Error::Arch(other.to_owned())),
    }
}

fn dpkg_owns(root: &Path, exe: &Path) -> bool {
    fs::read_to_string(root.join("var/lib/dpkg/info/otozane.list")).is_ok_and(|list| {
        list.lines()
            .any(|line| root.join(line.trim().trim_start_matches('/')) == exe)
    })
}

fn pacman_owns(root: &Path) -> bool {
    let Ok(entries) = fs::read_dir(root.join("var/lib/pacman/local")) else {
        return false;
    };
    entries
        .filter_map(Result::ok)
        .any(|entry| entry.file_name().to_string_lossy().starts_with("otozane-"))
}

fn rpm_owns(exe: &Path) -> bool {
    Command::new("rpm")
        .args(["-qf", "--queryformat", "%{NAME}"])
        .arg(exe)
        .output()
        .is_ok_and(|out| {
            out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "otozane"
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static NEXT: AtomicUsize = AtomicUsize::new(0);

    struct Temp(PathBuf);

    impl Temp {
        fn new(tag: &str) -> Self {
            let dir = std::env::temp_dir().join(format!(
                "otozane-update-{}-{tag}-{}",
                std::process::id(),
                NEXT.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn host_asset_arch() -> Option<(&'static str, &'static str)> {
        match std::env::consts::ARCH {
            "x86_64" => Some(("x86_64", "amd64")),
            "aarch64" => Some(("aarch64", "arm64")),
            _ => None,
        }
    }

    #[test]
    fn every_channel_returns_manual_notify_hint() {
        let Some((arch, deb_arch)) = host_asset_arch() else {
            return;
        };
        let cases = [
            (
                Install::Deb,
                format!("sudo apt install ./otozane_0.6.0-1_{deb_arch}.deb"),
            ),
            (
                Install::Rpm,
                format!("sudo dnf install ./otozane-0.6.0-1.{arch}.rpm"),
            ),
            (Install::Arch, "yay -S otozane-bin".to_owned()),
            (
                Install::User {
                    prefix: PathBuf::from("/tmp/prefix"),
                },
                format!("otozane-v0.6.0-linux-{arch}.tar.gz"),
            ),
            (Install::Unknown, "GitHub release page".to_owned()),
        ];
        for (install, expected) in cases {
            let Action::Notify { hint, .. } = install.action("0.6.0").unwrap();
            assert!(hint.contains(&expected), "{install:?}: {hint}");
            assert_eq!(
                install.action("v0.6.0").unwrap(),
                install.action("0.6.0").unwrap()
            );
        }
    }

    #[test]
    fn user_prefix_with_spaces_is_shell_quoted() {
        let Some((arch, _)) = host_asset_arch() else {
            return;
        };
        let install = Install::User {
            prefix: PathBuf::from("/home/user/My Apps/oto'zane"),
        };
        let Action::Notify { asset, hint } = install.action("0.6.0").unwrap();
        assert_eq!(
            asset.as_deref(),
            Some(format!("otozane-v0.6.0-linux-{arch}.tar.gz").as_str())
        );
        assert!(
            hint.contains("--prefix '/home/user/My Apps/oto'\\''zane'"),
            "{hint}"
        );
    }

    #[test]
    fn rejects_non_release_versions() {
        for bad in [
            "",
            "0.6",
            "0.6.0-rc1",
            "v",
            "../0.6.0",
            "0.6.0/../x",
            "0.6.0\n",
        ] {
            assert!(
                matches!(Install::Deb.action(bad), Err(Error::Version(_))),
                "{bad:?} was accepted"
            );
        }
    }

    #[test]
    fn detects_install_from_a_fake_root() {
        let root = Temp::new("detect");
        let exe = root.path().join("usr/bin/otozane");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        assert_eq!(Install::detect_at(root.path(), &exe), Install::Unknown);

        fs::create_dir_all(root.path().join("var/lib/dpkg/info")).unwrap();
        fs::write(
            root.path().join("var/lib/dpkg/info/otozane.list"),
            "/usr/bin/otozane\n",
        )
        .unwrap();
        assert_eq!(Install::detect_at(root.path(), &exe), Install::Deb);

        fs::create_dir_all(root.path().join("var/lib/pacman/local/otozane-bin-0.5.0-1")).unwrap();
        assert_eq!(Install::detect_at(root.path(), &exe), Install::Arch);
    }

    #[test]
    fn detects_a_user_prefix_install() {
        let root = Temp::new("detect-user");
        let prefix = root.path().join("home/u/.local");
        fs::create_dir_all(prefix.join("bin")).unwrap();
        fs::write(prefix.join("bin/otozane"), "").unwrap();
        fs::create_dir_all(prefix.join("lib/otozane")).unwrap();
        let exe = prefix.join("bin/otozane");
        assert_eq!(
            Install::detect_at(root.path(), &exe),
            Install::User { prefix }
        );
    }

    #[test]
    fn unowned_usr_install_stays_unknown() {
        let root = Temp::new("detect-usr");
        let exe = root.path().join("usr/bin/otozane");
        fs::create_dir_all(exe.parent().unwrap()).unwrap();
        fs::create_dir_all(root.path().join("usr/lib/otozane")).unwrap();
        assert_eq!(Install::detect_at(root.path(), &exe), Install::Unknown);
    }

    #[test]
    fn install_and_restart_fail_closed_for_all_channels() {
        let t = Temp::new("fail-closed");
        let staged = t.path().join("staged");
        fs::write(&staged, "payload").unwrap();
        for install in [
            Install::Deb,
            Install::Rpm,
            Install::Arch,
            Install::User {
                prefix: t.path().to_path_buf(),
            },
            Install::Unknown,
        ] {
            assert!(matches!(
                super::install(&install, "0.6.0", &staged),
                Err(Error::NotInstallable(_))
            ));
        }
        assert!(restart().is_err());
    }

    #[test]
    fn unsupported_arch_returns_arch_error_for_binary_channels_and_notify_for_arch_unknown() {
        let unsupported = Err(Error::Arch("riscv64".to_owned()));
        for install in [
            Install::Deb,
            Install::Rpm,
            Install::User {
                prefix: PathBuf::from("/tmp/prefix"),
            },
        ] {
            assert!(matches!(
                install.action_for("0.6.0", Err(Error::Arch("riscv64".to_owned()))),
                Err(Error::Arch(ref a)) if a == "riscv64"
            ));
        }
        for install in [Install::Arch, Install::Unknown] {
            assert!(matches!(
                install.action_for(
                    "0.6.0",
                    unsupported
                        .as_ref()
                        .map(|&v| v)
                        .map_err(|_| Error::Arch("riscv64".into()))
                ),
                Ok(Action::Notify { .. })
            ));
        }
    }
}
