use crate::update::{self, Action, Backend, Release};
use crate::update_release::{self, HttpTransport, Response, Transport, UpdateError};
use std::fs::{self, File};
use std::io;
use std::path::Path;

const MANUAL_UPDATE_ERROR: &str = "In-app updates are disabled in Otozane 1.0. Use the release page or your package manager to update.";

/// Builds the backend for this build's platform.
pub fn backend() -> Box<dyn Backend> {
    Box::new(Github::new(Https::new()))
}

/// An HTTPS transport, or the reason it could not be created.
enum Https {
    Ready(HttpTransport),
    Failed(String),
}

impl Https {
    fn new() -> Self {
        match HttpTransport::new() {
            Ok(transport) => Self::Ready(transport),
            Err(e) => Self::Failed(e.to_string()),
        }
    }
}

impl Transport for Https {
    fn get(&self, url: &str, limit: u64) -> Result<Response, UpdateError> {
        match self {
            Self::Ready(transport) => transport.get(url, limit),
            Self::Failed(e) => Err(UpdateError::Network(e.clone())),
        }
    }

    fn download(&self, url: &str, dest: &Path, limit: u64) -> Result<Response, UpdateError> {
        match self {
            Self::Ready(transport) => transport.download(url, dest, limit),
            Self::Failed(e) => Err(UpdateError::Network(e.clone())),
        }
    }
}

/// GitHub release checker paired with manual-only 1.0 platform fallback hints.
pub struct Github<T: Transport> {
    transport: T,
    platform: platform::Platform,
}

impl Github<Https> {
    fn new(transport: Https) -> Self {
        let staging = update::staging_dir();
        if let Err(e) = DownloadAttempt::reap_abandoned(&staging)
            && e.kind() != io::ErrorKind::NotFound
        {
            eprintln!("Could not clean up abandoned update downloads: {e}");
        }
        Self::with_transport(transport)
    }
}

impl<T: Transport> Github<T> {
    fn with_transport(transport: T) -> Self {
        Self {
            transport,
            platform: platform::Platform::new(),
        }
    }

    /// The release check and the platform decision, without the worker.
    fn prepared(&mut self, current: &str) -> Result<Option<Release>, String> {
        let found = update_release::check(&self.transport, current).map_err(check_message)?;
        let Some(found) = found else {
            return Ok(None);
        };
        let version = found.version.to_string();
        let action = self.platform.select(&version, &found.release);
        let page_url = format!(
            "https://github.com/{}/releases/tag/{}",
            update_release::REPO,
            found.release.tag_name
        );
        let notes = found.release.notes().to_string();
        let id = found.release.id;
        Ok(Some(Release {
            id,
            version,
            notes,
            page_url,
            action,
        }))
    }
}

impl<T: Transport + Send + 'static> Backend for Github<T> {
    fn check(&mut self) -> Result<Option<Release>, String> {
        self.prepared(update::app_version())
    }

    fn stage(&mut self, _release: &Release) -> Result<(), String> {
        Err(MANUAL_UPDATE_ERROR.into())
    }

    fn discard(&mut self) {}

    fn apply(&mut self) -> Result<(), String> {
        Err(MANUAL_UPDATE_ERROR.into())
    }

    fn restart(&mut self) -> Result<(), String> {
        Err(MANUAL_UPDATE_ERROR.into())
    }
}

struct DownloadAttempt {
    #[cfg(test)]
    dir: tempfile::TempDir,
    #[cfg(test)]
    _lease: File,
}

impl DownloadAttempt {
    const PREFIX: &str = "download-attempt-";
    const LEASE: &str = "active.lock";

    #[cfg(test)]
    fn new(staging: &Path) -> io::Result<Self> {
        fs::create_dir_all(staging)?;
        let registry = File::open(staging)?;
        registry.lock()?;
        let dir = tempfile::Builder::new()
            .prefix(Self::PREFIX)
            .tempdir_in(staging)?;
        let lease = File::create(dir.path().join(Self::LEASE))?;
        lease.lock()?;
        Ok(Self { dir, _lease: lease })
    }

    #[cfg(test)]
    fn path(&self) -> &Path {
        self.dir.path()
    }

    fn reap_abandoned(staging: &Path) -> io::Result<()> {
        // The registry lock covers the gap between creating a directory and locking its lease.
        let registry = File::open(staging)?;
        match registry.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        for entry in fs::read_dir(staging)?.filter_map(Result::ok) {
            if !entry
                .file_name()
                .as_encoded_bytes()
                .starts_with(Self::PREFIX.as_bytes())
                || !entry.file_type().is_ok_and(|kind| kind.is_dir())
            {
                continue;
            }
            let path = entry.path();
            match File::open(path.join(Self::LEASE)) {
                Ok(lease) if lease.try_lock().is_ok() => {
                    let _ = fs::remove_dir_all(path);
                }
                Err(e) if e.kind() == io::ErrorKind::NotFound => {
                    let _ = fs::remove_dir(path);
                }
                _ => {}
            }
        }
        Ok(())
    }
}

fn check_message(e: UpdateError) -> String {
    match e {
        UpdateError::Network(_) => {
            "Could not reach GitHub. Check the connection and try again.".into()
        }
        UpdateError::RateLimited { .. } => {
            "GitHub's rate limit is exhausted. Try again later or use the release page.".into()
        }
        UpdateError::Http { status } => {
            format!("GitHub returned HTTP {status}. Try again later or use the release page.")
        }
        e => format!("Could not read the latest release: {e}"),
    }
}

#[cfg(target_os = "macos")]
mod platform {
    use super::*;
    use crate::update_macos;

    pub struct Platform;

    impl Platform {
        pub fn new() -> Self {
            Self
        }

        pub fn select(&mut self, version: &str, release: &update_release::Release) -> Action {
            if let Err(reason) = update_macos::detect() {
                return page(&reason);
            }
            let asset = match update_macos::asset_name(version) {
                Ok(asset) => asset,
                Err(reason) => return page(&reason),
            };
            if release.asset(&asset).is_err() {
                return page("The release has no macOS package for this installation.");
            }
            Action::ReleasePage {
                hint: "Stop the audio service from Otozane, download the latest DMG from the GitHub release page, replace Otozane.app, reopen Otozane, and start the audio service so the new otozaned runs.".to_string(),
            }
        }
    }

    fn page(reason: &str) -> Action {
        Action::ReleasePage {
            hint: format!("{reason} Download the latest release from the GitHub release page."),
        }
    }
}

#[cfg(target_os = "linux")]
mod platform {
    use super::*;
    use crate::update_linux::{self, Install};

    pub struct Platform;

    impl Platform {
        pub fn new() -> Self {
            Self
        }

        pub fn select(&mut self, version: &str, release: &update_release::Release) -> Action {
            let install = Install::detect();
            match install.action(version) {
                Ok(update_linux::Action::Notify { asset, hint }) => {
                    if let Some(asset) = asset
                        && release.asset(&asset).is_err()
                    {
                        return page("The release has no Linux package for this installation.");
                    }
                    Action::ReleasePage { hint }
                }
                Err(e) => page(&e.to_string()),
            }
        }
    }

    fn page(reason: &str) -> Action {
        Action::ReleasePage {
            hint: format!(
                "{reason} Download the latest release: {}",
                update_linux::RELEASES_URL
            ),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update_release::LATEST_RELEASE_URL;

    const RELEASE_JSON: &str = include_str!("../tests/fixtures/release_latest.json");
    const RELEASE_NO_SUMS_JSON: &str = include_str!("../tests/fixtures/release_without_sums.json");

    struct Fixture {
        offline: bool,
        status: u16,
        rate_limited: bool,
        release_body: Vec<u8>,
        download_called: std::sync::atomic::AtomicBool,
    }

    impl Fixture {
        fn new() -> Self {
            Self {
                offline: false,
                status: 200,
                rate_limited: false,
                release_body: RELEASE_JSON.as_bytes().to_vec(),
                download_called: std::sync::atomic::AtomicBool::new(false),
            }
        }
    }

    impl Transport for Fixture {
        fn get(&self, url: &str, _limit: u64) -> Result<Response, UpdateError> {
            if self.offline {
                return Err(UpdateError::Network("offline".into()));
            }
            if url == LATEST_RELEASE_URL {
                let body = if self.status == 200 {
                    self.release_body.clone()
                } else {
                    Vec::new()
                };
                Ok(Response {
                    status: self.status,
                    rate_limited: self.rate_limited,
                    reset_at: None,
                    body,
                })
            } else {
                Err(UpdateError::Http { status: 404 })
            }
        }

        fn download(&self, _url: &str, _dest: &Path, _limit: u64) -> Result<Response, UpdateError> {
            self.download_called
                .store(true, std::sync::atomic::Ordering::SeqCst);
            Err(UpdateError::Network(
                "downloads must not be called in 1.0".into(),
            ))
        }
    }

    #[test]
    fn newer_release_carries_notes_and_a_page() {
        let mut backend = Github::with_transport(Fixture::new());
        let found = backend.prepared("0.5.0").unwrap().unwrap();
        assert_eq!(found.version, "0.6.0");
        assert!(found.notes.contains("Update from the app"));
        assert_eq!(
            found.page_url,
            "https://github.com/binido/Otozane/releases/tag/v0.6.0"
        );
        match found.action {
            Action::ReleasePage { hint } => assert!(!hint.is_empty()),
            Action::Update => panic!("in-app update must be disabled in 1.0"),
        }
        assert_eq!(backend.prepared("0.6.0").unwrap(), None);
        assert_eq!(backend.prepared("0.7.0").unwrap(), None);
    }

    #[test]
    fn installs_the_app_cannot_replace_only_get_the_release_page() {
        let mut backend = Github::with_transport(Fixture::new());
        let found = backend.prepared("0.5.0").unwrap().unwrap();
        assert!(
            matches!(found.action, Action::ReleasePage { .. }),
            "{:?}",
            found.action
        );
        assert!(backend.stage(&found).is_err(), "stage must fail closed");
        assert!(backend.apply().is_err(), "apply must fail closed");
        assert!(backend.restart().is_err(), "restart must fail closed");
        assert!(
            !backend
                .transport
                .download_called
                .load(std::sync::atomic::Ordering::SeqCst),
            "download must never be invoked"
        );
    }

    #[test]
    fn offline_check_says_what_to_do() {
        let mut fixture = Fixture::new();
        fixture.offline = true;
        let mut backend = Github::with_transport(fixture);
        let error = backend.prepared("0.5.0").unwrap_err();
        assert!(error.contains("Could not reach GitHub"), "{error}");
    }

    #[test]
    fn rate_limited_check_is_reported() {
        let mut fixture = Fixture::new();
        fixture.status = 403;
        fixture.rate_limited = true;
        let mut backend = Github::with_transport(fixture);
        let error = backend.prepared("0.5.0").unwrap_err();
        assert!(error.contains("rate limit"), "{error}");
    }

    #[test]
    fn startup_skips_cleanup_while_the_registry_is_busy() {
        let staging = tempfile::tempdir().unwrap();
        let attempt = DownloadAttempt::new(staging.path()).unwrap();
        let abandoned = attempt.dir.keep();
        drop(attempt._lease);
        let registry = File::open(staging.path()).unwrap();
        registry.lock().unwrap();

        let path = staging.path().to_path_buf();
        let (tx, rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            let _ = tx.send(DownloadAttempt::reap_abandoned(&path));
        });
        let skipped = rx.recv_timeout(std::time::Duration::from_secs(2));
        let kept_archive = abandoned.exists();
        drop(registry);
        worker.join().unwrap();
        skipped.unwrap().unwrap();
        assert!(kept_archive);
        DownloadAttempt::reap_abandoned(staging.path()).unwrap();
        assert!(!abandoned.exists());
    }

    #[test]
    fn startup_reaps_partial_downloads_from_exited_workers_only() {
        let staging = tempfile::tempdir().unwrap();
        let active = DownloadAttempt::new(staging.path()).unwrap();
        let abandoned = DownloadAttempt::new(staging.path()).unwrap();
        fs::write(abandoned.path().join(".package.part"), "partial").unwrap();
        let path = abandoned.dir.keep();
        drop(abandoned._lease);

        DownloadAttempt::reap_abandoned(staging.path()).unwrap();
        assert!(active.path().is_dir());
        assert!(!path.exists());
    }

    #[test]
    fn verified_and_unverified_releases_never_unlock_in_app_install() {
        let sandbox = tempfile::tempdir().unwrap();
        let app_bin = sandbox.path().join("otozane");
        let service_bin = sandbox.path().join("otozaned");
        let profile = sandbox.path().join("profiles/default.toml");
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(&app_bin, b"installed-app").unwrap();
        fs::write(&service_bin, b"installed-service").unwrap();
        fs::write(&profile, b"name = 'Default'\n").unwrap();

        for body in [RELEASE_JSON, RELEASE_NO_SUMS_JSON] {
            let mut fixture = Fixture::new();
            fixture.release_body = body.as_bytes().to_vec();
            let mut backend = Github::with_transport(fixture);
            let found = backend.prepared("0.5.0").unwrap().unwrap();
            assert!(matches!(found.action, Action::ReleasePage { .. }));
            assert!(backend.stage(&found).is_err());
            assert!(backend.apply().is_err());
            assert!(backend.restart().is_err());
            assert!(
                !backend
                    .transport
                    .download_called
                    .load(std::sync::atomic::Ordering::SeqCst)
            );
        }

        assert_eq!(fs::read(&app_bin).unwrap(), b"installed-app");
        assert_eq!(fs::read(&service_bin).unwrap(), b"installed-service");
        assert_eq!(fs::read(&profile).unwrap(), b"name = 'Default'\n");
    }

    #[test]
    fn failed_checks_preserve_installed_files_and_report_actionable_errors() {
        let sandbox = tempfile::tempdir().unwrap();
        let app_bin = sandbox.path().join("otozane");
        let profile = sandbox.path().join("profiles/default.toml");
        fs::create_dir_all(profile.parent().unwrap()).unwrap();
        fs::write(&app_bin, b"installed-app").unwrap();
        fs::write(&profile, b"name = 'Default'\n").unwrap();

        let mut http_err = Fixture::new();
        http_err.status = 502;
        let err = Github::with_transport(http_err)
            .prepared("0.5.0")
            .unwrap_err();
        assert!(err.contains("HTTP 502"), "{err}");

        let mut invalid_json = Fixture::new();
        invalid_json.release_body = b"{invalid".to_vec();
        let err = Github::with_transport(invalid_json)
            .prepared("0.5.0")
            .unwrap_err();
        assert!(err.contains("Could not read the latest release"), "{err}");

        assert_eq!(fs::read(&app_bin).unwrap(), b"installed-app");
        assert_eq!(fs::read(&profile).unwrap(), b"name = 'Default'\n");
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_platform_select_always_returns_release_page() {
        let release = crate::update_release::parse_release(RELEASE_JSON.as_bytes()).unwrap();
        let mut platform = platform::Platform::new();
        let action = platform.select("0.6.0", &release);
        assert!(matches!(action, Action::ReleasePage { ref hint } if !hint.is_empty()));

        let mut no_assets_release = release.clone();
        no_assets_release.assets.clear();
        let action = platform.select("0.6.0", &no_assets_release);
        assert!(matches!(action, Action::ReleasePage { ref hint } if !hint.is_empty()));
    }
}
