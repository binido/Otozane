//! Third-party plugin hosting. Plugins run in the process that loads them;
//! there is no crash isolation for instances in the chain.

pub mod au;
pub mod clap;
pub mod jsfx;
pub mod ladspa;
pub mod lv2;
pub mod vst3;

use otozane_core::config::{PluginFormat, PluginRef};
use otozane_core::effects::Processor;
use otozane_core::param::ParamDesc;
use otozane_core::protocol::{PluginInfo, PluginList};

/// A scan helper prints one JSON array. A hostile plugin can write to stdout
/// itself, so bound what the parent keeps in memory.
const SCAN_OUTPUT_LIMIT: usize = 1 << 20;

/// Non-real-time access to a loaded plugin instance.
pub trait PluginControl {
    /// Display text for a normalized parameter value.
    fn value_text(&self, index: usize, value: f32) -> String;
    /// Mirrors a parameter change to the plugin's controller.
    fn set_value(&self, index: usize, value: f32);
    /// Returns `Ok(Some(bytes))` when the plugin saved a state payload (even if
    /// empty), `Ok(None)` when the format or plugin does not support opaque
    /// state, or `Err` when saving state failed.
    fn save_state(&self) -> Result<Option<Vec<u8>>, String>;
    /// Deliver pending callbacks on the plugin's control thread.
    fn poll(&self) {}
    /// A runtime error reported by the audio processor.
    fn runtime_error(&self) -> Option<&'static str> {
        None
    }
    /// The plugin asked the host to restart it (e.g. its latency changed).
    fn needs_restart(&self) -> bool;
}

/// A loaded plugin: the audio half goes to the engine, the control half stays with the host.
pub struct Instance {
    pub processor: Box<dyn Processor>,
    pub control: Box<dyn PluginControl>,
    pub params: Vec<ParamDesc>,
    pub values: Vec<f32>,
}

pub fn instantiate(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    instantiate_with_params(
        plugin,
        state,
        &std::collections::BTreeMap::new(),
        sample_rate,
        channels,
        max_block,
    )
}

pub fn instantiate_with_params(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    params: &std::collections::BTreeMap<String, f32>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    match plugin.format {
        PluginFormat::Vst3 => {
            vst3::instantiate_with_params(plugin, state, params, sample_rate, channels, max_block)
        }
        PluginFormat::Jsfx => {
            jsfx::instantiate_with_params(plugin, state, params, sample_rate, channels, max_block)
        }
        PluginFormat::Clap => {
            clap::instantiate(plugin, state, params, sample_rate, channels, max_block)
        }
        PluginFormat::Au => {
            au::instantiate(plugin, state, params, sample_rate, channels, max_block)
        }
        PluginFormat::Lv2 => {
            lv2::instantiate(plugin, state, params, sample_rate, channels, max_block)
        }
        PluginFormat::Ladspa => {
            ladspa::instantiate(plugin, state, params, sample_rate, channels, max_block)
        }
    }
}

/// Hex encoding for plugin state stored in profiles.
pub fn encode_state(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn decode_state(s: &str) -> Option<Vec<u8>> {
    if !s.len().is_multiple_of(2) {
        return None;
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok())
        .collect()
}

/// Effects in one bundle, as printed by the scan helper. Runs in the helper process.
pub fn scan_bundle(path: &std::path::Path) -> Result<Vec<PluginInfo>, String> {
    Ok(vst3::scan(path)?
        .into_iter()
        .map(|(plugin, category)| PluginInfo { plugin, category })
        .collect())
}

/// Moves the scanner helper's stdout pipe to a private cloexec descriptor and
/// redirects `STDOUT_FILENO` to `STDERR_FILENO` (or `/dev/null`) so native
/// plugin writes to stdout cannot corrupt the JSON response.
pub fn isolate_scanner_stdout() -> Option<std::fs::File> {
    isolate_stdout_fds(libc::STDOUT_FILENO, libc::STDERR_FILENO)
}

fn isolate_stdout_fds(stdout_fd: i32, stderr_fd: i32) -> Option<std::fs::File> {
    use std::os::fd::{AsRawFd, FromRawFd};

    // SAFETY: duplicating `stdout_fd` with F_DUPFD_CLOEXEC leaves `stdout_fd`
    // intact and returns a new owned file descriptor on success.
    let saved = unsafe { libc::fcntl(stdout_fd, libc::F_DUPFD_CLOEXEC, 3) };
    if saved < 0 {
        return None;
    }
    // SAFETY: `saved` is a newly created descriptor owned exclusively by this File.
    let out = unsafe { std::fs::File::from_raw_fd(saved) };

    // SAFETY: redirecting `stdout_fd` to `stderr_fd` (bound to /dev/null by the
    // parent) keeps plugin stdout writes off the JSON pipe.
    if unsafe { libc::dup2(stderr_fd, stdout_fd) } == -1
        && let Ok(devnull) = std::fs::OpenOptions::new().write(true).open("/dev/null")
    {
        // SAFETY: `devnull` is an open file descriptor for `/dev/null`.
        let _ = unsafe { libc::dup2(devnull.as_raw_fd(), stdout_fd) };
    }
    Some(out)
}

/// Scans the supplied roots, plus format-specific roots for CLAP, LV2, and LADSPA.
/// A separate helper runs for each native candidate. JSFX metadata is read
/// in this process without loading the script.
pub fn scan_dirs(
    dirs: &[std::path::PathBuf],
    clap_dirs: &[std::path::PathBuf],
    lv2_dirs: &[std::path::PathBuf],
    ladspa_dirs: &[std::path::PathBuf],
    au_components: &[String],
    scanner: &std::path::Path,
    cancelled: impl Fn() -> bool,
) -> Option<PluginList> {
    use std::process::Command;
    let mut list = PluginList {
        dirs: dirs
            .iter()
            .chain(clap_dirs)
            .chain(lv2_dirs)
            .chain(ladspa_dirs)
            .map(|dir| dir.display().to_string())
            .collect::<std::collections::BTreeSet<_>>()
            .into_iter()
            .collect(),
        ..Default::default()
    };
    let mut bundles: Vec<_> = dirs
        .iter()
        .flat_map(|dir| {
            vst3::find_bundles(dir)
                .into_iter()
                .map(|path| (path, PluginFormat::Vst3))
        })
        .chain(dirs.iter().chain(clap_dirs).flat_map(|dir| {
            clap::find_bundles(dir)
                .into_iter()
                .map(|path| (path, PluginFormat::Clap))
        }))
        .chain(dirs.iter().chain(lv2_dirs).flat_map(|dir| {
            lv2::find_bundles(dir)
                .into_iter()
                .map(|path| (path, PluginFormat::Lv2))
        }))
        .chain(ladspa_dirs.iter().flat_map(|dir| {
            ladspa::find_libraries(dir)
                .into_iter()
                .map(|path| (path, PluginFormat::Ladspa))
        }))
        .collect();
    bundles.sort_unstable_by(|(left, _), (right, _)| left.cmp(right));
    let mut seen_bundles = std::collections::HashSet::new();
    for (bundle, format) in bundles {
        if cancelled() {
            return None;
        }
        let resolved = std::fs::canonicalize(&bundle).unwrap_or_else(|_| bundle.clone());
        if !seen_bundles.insert((format, resolved)) {
            continue;
        }
        let name = bundle.display().to_string();
        let mut command = Command::new(scanner);
        match format {
            PluginFormat::Clap => {
                command.args(["--scan-format", "clap"]);
            }
            PluginFormat::Lv2 => {
                command.args(["--scan-format", "lv2"]);
            }
            PluginFormat::Ladspa => {
                command.args(["--scan-format", "ladspa"]);
            }
            _ => {
                command.arg("--scan");
            }
        }
        command.arg(&bundle);
        if !run_scanner(command, name, &mut list, &cancelled) {
            return None;
        }
    }
    let scripts: std::collections::BTreeSet<_> =
        dirs.iter().flat_map(|d| jsfx::find_scripts(d)).collect();
    for script in scripts {
        if cancelled() {
            return None;
        }
        match jsfx::scan(&script) {
            Ok((plugin, category)) => list.plugins.push(PluginInfo { plugin, category }),
            Err(e) => list.errors.push((script.display().to_string(), e)),
        }
    }
    let mut seen_au = std::collections::HashSet::new();
    for uid in au_components {
        if cancelled() {
            return None;
        }
        if !seen_au.insert(uid.as_str()) {
            continue;
        }
        let mut command = Command::new(scanner);
        command.args(["--scan-format", "au", uid]);
        if !run_scanner(command, uid.clone(), &mut list, &cancelled) {
            return None;
        }
    }
    list.plugins.sort_by(|a, b| {
        a.plugin
            .name
            .to_lowercase()
            .cmp(&b.plugin.name.to_lowercase())
    });
    (!cancelled()).then_some(list)
}

#[cfg(target_os = "linux")]
fn bind_scanner_to_parent(command: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;

    let parent = std::process::id();
    // SAFETY: the post-fork child only issues Linux syscalls and constructs
    // raw OS errors. No allocation, locks or inherited application state.
    unsafe {
        command.pre_exec(move || {
            if libc::prctl(
                libc::PR_SET_PDEATHSIG,
                libc::SIGKILL as libc::c_ulong,
                0usize,
                0usize,
                0usize,
            ) != 0
            {
                return Err(std::io::Error::last_os_error());
            }
            // The parent could have exited between fork and prctl.
            if libc::getppid() as u32 != parent {
                return Err(std::io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
}

fn run_scanner(
    mut command: std::process::Command,
    name: String,
    list: &mut PluginList,
    cancelled: &impl Fn() -> bool,
) -> bool {
    use std::process::Stdio;
    #[cfg(target_os = "linux")]
    bind_scanner_to_parent(&mut command);
    let child = command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn();
    let mut child = match child {
        Ok(c) => c,
        Err(e) => {
            list.errors
                .push((name, format!("cannot start scanner: {e}")));
            return true;
        }
    };
    let outcome = read_scanner_output(&mut child, cancelled);
    if !matches!(outcome, Ok(Some(_))) {
        let _ = child.kill();
        let _ = child.wait();
    }
    if cancelled() {
        return false;
    }
    match outcome {
        Err(e) => list.errors.push((name, format!("scanner output: {e}"))),
        Ok(None) => list.errors.push((name, "timed out while loading".into())),
        Ok(Some((s, stdout))) if !s.success() => {
            let stdout = String::from_utf8_lossy(&stdout);
            let why = stdout
                .trim()
                .strip_prefix("error: ")
                .unwrap_or("crashed while loading");
            list.errors.push((name, format!("{why} ({s})")));
        }
        Ok(Some((_, stdout))) => match serde_json::from_slice::<Vec<PluginInfo>>(&stdout) {
            Ok(v) => list.plugins.extend(v),
            Err(e) => list
                .errors
                .push((name, format!("invalid scanner output: {e}"))),
        },
    }
    true
}

fn read_scanner_output(
    child: &mut std::process::Child,
    cancelled: impl Fn() -> bool,
) -> std::io::Result<Option<(std::process::ExitStatus, Vec<u8>)>> {
    use std::io::{Error, ErrorKind, Read};
    use std::os::fd::AsRawFd;
    use std::time::{Duration, Instant};

    let mut stdout = child.stdout.take().expect("piped");
    // SAFETY: stdout owns the descriptor for both calls.
    let flags = unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_GETFL) };
    if flags == -1
        || unsafe { libc::fcntl(stdout.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK) } == -1
    {
        return Err(Error::last_os_error());
    }

    let limit = Instant::now() + Duration::from_secs(30);
    let mut drain_limit = None;
    let mut output = Vec::new();
    let mut buffer = [0; 8192];
    while !cancelled() {
        let status = child.try_wait()?;
        if status.is_some() {
            drain_limit.get_or_insert_with(|| Instant::now() + Duration::from_millis(250));
        }
        if Instant::now() >= drain_limit.unwrap_or(limit) {
            return Ok(None);
        }
        match stdout.read(&mut buffer) {
            Ok(0) => {}
            Ok(n) => {
                if output.len() + n > SCAN_OUTPUT_LIMIT {
                    return Err(Error::other("scanner output too large"));
                }
                output.extend_from_slice(&buffer[..n]);
                continue;
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {}
            Err(e) if e.kind() == ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
        // Once the scanner exits, a descendant holding stdout open cannot delay the result.
        if let Some(status) = status {
            return Ok(Some((status, output)));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    Ok(None)
}

/// Standard plugin directories plus `extra`.
pub fn search_dirs(extra: &[String]) -> Vec<std::path::PathBuf> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for p in vst3::default_dirs()
        .into_iter()
        .chain(jsfx::default_dirs())
        .chain(
            extra
                .iter()
                .filter(|s| !s.is_empty())
                .map(std::path::PathBuf::from),
        )
    {
        if !p.as_os_str().is_empty() && seen.insert(p.clone()) {
            out.push(p);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use std::process::{Command, Stdio};
    use std::time::{Duration, Instant};

    #[test]
    fn native_bundle_aliases_are_deduplicated_within_each_format() {
        use otozane_core::config::PluginFormat;
        use std::os::unix::fs::{PermissionsExt, symlink};

        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("B.clap");
        std::fs::write(&bundle, []).unwrap();
        symlink(&bundle, dir.path().join("A.vst3")).unwrap();
        symlink(&bundle, dir.path().join("C.clap")).unwrap();
        let scanner = dir.path().join("scan.sh");
        std::fs::write(
            &scanner,
            r#"#!/bin/sh
if [ "$1" = "--scan-format" ]; then format=clap; else format=vst3; fi
printf '[{"plugin":{"format":"%s","path":"alias-test","name":"Alias test","uid":"otozane-test-alias"},"category":"Fx"}]\n' "$format"
"#,
        )
        .unwrap();
        std::fs::set_permissions(&scanner, std::fs::Permissions::from_mode(0o700)).unwrap();

        let list = super::scan_dirs(
            &[dir.path().to_path_buf()],
            &[],
            &[],
            &[],
            &[],
            &scanner,
            || false,
        )
        .unwrap();
        let formats: Vec<_> = list
            .plugins
            .iter()
            .filter(|entry| entry.plugin.uid == "otozane-test-alias")
            .map(|entry| entry.plugin.format)
            .collect();
        assert_eq!(formats, [PluginFormat::Vst3, PluginFormat::Clap]);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn scanner_dies_when_its_spawning_thread_exits() {
        use std::os::unix::process::ExitStatusExt;

        // Linux tracks the thread that called fork. Keep the process alive
        // so the test can reap the helper and verify its exit signal.
        let mut child = std::thread::spawn(|| {
            let mut command = Command::new("sleep");
            super::bind_scanner_to_parent(&mut command);
            command.arg("5").spawn().unwrap()
        })
        .join()
        .unwrap();
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
    }

    #[test]
    fn scanner_finishes_while_descendant_keeps_stdout_open() {
        let dir = tempfile::tempdir().unwrap();
        let mut scanner = Command::new("sh")
            .arg("-c")
            .arg("sleep 6 & echo $! > pid; printf '%131072s[]' ''")
            .current_dir(dir.path())
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let start = Instant::now();
        let result = super::read_scanner_output(&mut scanner, || false);
        let elapsed = start.elapsed();
        let pid: libc::pid_t = std::fs::read_to_string(dir.path().join("pid"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        // SAFETY: the PID belongs to the sleep process started by this test.
        unsafe { libc::kill(pid, libc::SIGTERM) };
        let (status, output) = result.unwrap().unwrap();
        assert!(elapsed < Duration::from_secs(3), "{elapsed:?}");
        assert!(status.success());
        assert_eq!(output.len(), 131_074);
        assert!(output.ends_with(b"[]"));
    }

    #[test]
    fn scanner_output_is_bounded() {
        let mut scanner = Command::new("sh")
            .arg("-c")
            .arg("while :; do printf x; done")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let result = super::read_scanner_output(&mut scanner, || false);
        let _ = scanner.kill();
        let _ = scanner.wait();
        assert!(result.is_err());
    }

    #[test]
    fn state_hex_round_trip() {
        let b = vec![0u8, 1, 0xab, 0xff];
        assert_eq!(super::decode_state(&super::encode_state(&b)), Some(b));
        assert_eq!(super::decode_state("abc"), None);
        assert_eq!(super::decode_state("zz"), None);
    }

    #[test]
    fn search_dirs_skips_empty_and_deduplicates_non_adjacent_entries() {
        let first = super::vst3::default_dirs()
            .into_iter()
            .next()
            .unwrap()
            .display()
            .to_string();
        let dirs =
            super::search_dirs(&["".into(), first.clone(), "/tmp/custom-vst3".into(), first]);
        assert!(dirs.iter().all(|d| !d.as_os_str().is_empty()));
        assert_eq!(
            dirs.iter()
                .filter(|d| d.as_os_str() == "/tmp/custom-vst3")
                .count(),
            1
        );
        let unique: std::collections::HashSet<_> = dirs.iter().collect();
        assert_eq!(unique.len(), dirs.len());
    }

    #[test]
    fn scanner_stdout_isolation_redirects_plugin_writes_off_json_pipe() {
        use std::io::{Read, Write};
        use std::os::fd::FromRawFd;

        let mut json_pipe = [0; 2];
        let mut stderr_pipe = [0; 2];
        // SAFETY: both arrays are valid 2-element buffers for `pipe`.
        assert_eq!(unsafe { libc::pipe(json_pipe.as_mut_ptr()) }, 0);
        assert_eq!(unsafe { libc::pipe(stderr_pipe.as_mut_ptr()) }, 0);

        let mut isolated = super::isolate_stdout_fds(json_pipe[1], stderr_pipe[1]).unwrap();
        // SAFETY: `json_pipe[1]` now points to `stderr_pipe[1]`, simulating a
        // plugin writing directly to C stdout after isolation.
        let mut fake_stdout = unsafe { std::fs::File::from_raw_fd(json_pipe[1]) };
        let mut json_reader = unsafe { std::fs::File::from_raw_fd(json_pipe[0]) };
        let mut stderr_reader = unsafe { std::fs::File::from_raw_fd(stderr_pipe[0]) };
        // SAFETY: close the original write end so readers reach EOF once dropped.
        unsafe { libc::close(stderr_pipe[1]) };

        writeln!(fake_stdout, "[dpf] TODO Lookup(19)").unwrap();
        drop(fake_stdout);
        writeln!(isolated, "[]").unwrap();
        drop(isolated);

        let mut json_out = String::new();
        json_reader.read_to_string(&mut json_out).unwrap();
        let mut stderr_out = String::new();
        stderr_reader.read_to_string(&mut stderr_out).unwrap();

        assert_eq!(json_out, "[]\n");
        assert!(stderr_out.contains("[dpf] TODO Lookup(19)"));
    }

    #[test]
    fn missing_plugins_report_actionable_errors_for_all_formats() {
        use otozane_core::config::{PluginFormat, PluginRef};

        let missing = |format, path: &str, uid: &str, name: &str| PluginRef {
            format,
            path: path.into(),
            uid: uid.into(),
            name: name.into(),
            vendor: "MissingVendor".into(),
        };

        let cases = [
            (
                missing(
                    PluginFormat::Vst3,
                    "/nonexistent/otozane/Missing.vst3",
                    "0123456789ABCDEF0123456789ABCDEF",
                    "Missing VST3",
                ),
                "does not exist",
            ),
            (
                missing(
                    PluginFormat::Clap,
                    "/nonexistent/otozane/Missing.clap",
                    "org.example.missing",
                    "Missing CLAP",
                ),
                "does not exist",
            ),
            (
                missing(
                    PluginFormat::Lv2,
                    "/nonexistent/otozane/Missing.lv2",
                    "http://example.org/missing",
                    "Missing LV2",
                ),
                "does not exist",
            ),
            (
                missing(
                    PluginFormat::Ladspa,
                    "/nonexistent/otozane/missing.so",
                    "999999",
                    "Missing LADSPA",
                ),
                "does not exist",
            ),
            (
                missing(
                    PluginFormat::Jsfx,
                    "/nonexistent/otozane/missing.jsfx",
                    "",
                    "Missing JSFX",
                ),
                if cfg!(ysfx) {
                    "does not exist"
                } else {
                    "built without JSFX support"
                },
            ),
            (
                missing(
                    PluginFormat::Au,
                    "",
                    "61756678:30303030:30303030",
                    "Missing AU",
                ),
                if cfg!(target_os = "macos") {
                    "not found in system registry"
                } else {
                    "only supported on macOS"
                },
            ),
        ];

        for (plugin, expected) in cases {
            let err = super::instantiate(&plugin, None, 48_000.0, 2, 1024)
                .err()
                .unwrap_or_else(|| panic!("expected {:?} load to fail", plugin.format));
            assert!(
                err.contains(expected),
                "unexpected {:?} error (expected {expected:?}): {err}",
                plugin.format
            );
        }
    }
}
