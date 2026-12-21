//! `otozaned`: runs the audio engine and audio backend, and serves the
//! IPC socket used by the desktop UI and other clients.

mod service;
mod store;

#[cfg(target_os = "macos")]
use otozane_coreaudio as backend;
#[cfg(target_os = "linux")]
use otozane_pipewire as backend;

use otozane_core::config::Profile;
use otozane_core::protocol::{self, Request, Response};
use otozane_core::{SAMPLE_RATE, engine};
use service::{PLUGIN_CACHE_FILE, Service};
use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Requests larger than this are rejected (a full chain is a few KiB).
const MAX_LINE: u64 = 1 << 20;

enum State {
    Active(Box<Service>),
    #[cfg(target_os = "linux")]
    Holding,
    Exiting,
}

struct Command {
    request: Request,
    reply: mpsc::Sender<Response>,
    written: Receiver<()>,
}

/// The service can close admission without discarding buffered requests.
struct CommandSender {
    sender: Mutex<Option<SyncSender<Command>>>,
    space: Condvar,
}

impl CommandSender {
    fn send(&self, mut command: Command) -> bool {
        let mut sender = self.sender.lock().unwrap();
        while let Some(open) = sender.as_ref() {
            match open.try_send(command) {
                Ok(()) => return true,
                Err(TrySendError::Disconnected(_)) => return false,
                Err(TrySendError::Full(pending)) => {
                    command = pending;
                    sender = self.space.wait(sender).unwrap();
                }
            }
        }
        false
    }

    fn notify_space(&self) {
        let _sender = self.sender.lock().unwrap();
        self.space.notify_one();
    }

    fn close(&self) {
        self.sender.lock().unwrap().take();
        self.space.notify_all();
    }
}

fn finish_commands(
    sender: &CommandSender,
    commands: &Receiver<Command>,
    final_reply: Option<Receiver<()>>,
) {
    sender.close();
    let mut replies: Vec<_> = final_reply.into_iter().collect();
    for command in commands.try_iter() {
        let _ = command.reply.send(Response::Stopped);
        replies.push(command.written);
    }

    // Only connection threads write to sockets. Every outstanding reply
    // shares one deadline so a slow client cannot delay service shutdown.
    let deadline = Instant::now() + Duration::from_millis(250);
    for reply in replies {
        let _ = reply.recv_timeout(deadline.saturating_duration_since(Instant::now()));
    }
}

impl State {
    fn tick(&mut self) -> Option<Duration> {
        match self {
            Self::Active(svc) => {
                svc.tick();
                Some(Duration::from_millis(100))
            }
            #[cfg(target_os = "linux")]
            Self::Holding => Some(Duration::from_secs(1)),
            Self::Exiting => None,
        }
    }
}

fn main() {
    if let Some(arg) = std::env::args().nth(1) {
        match arg.as_str() {
            "--version" => println!("otozaned {}", env!("CARGO_PKG_VERSION")),
            // The helper has one target and its own process-wide main thread.
            "--scan" => scan_helper(2, otozane_plugins::scan_bundle),
            "--scan-format" if std::env::args().nth(2).as_deref() == Some("clap") => {
                scan_helper(3, otozane_plugins::clap::scan)
            }
            "--scan-format" if std::env::args().nth(2).as_deref() == Some("au") => {
                scan_target_helper(3, otozane_plugins::au::scan)
            }
            "--scan-format" if std::env::args().nth(2).as_deref() == Some("lv2") => {
                scan_helper(3, otozane_plugins::lv2::scan)
            }
            "--scan-format" if std::env::args().nth(2).as_deref() == Some("ladspa") => {
                scan_helper(3, otozane_plugins::ladspa::scan)
            }
            _ => println!(
                "Usage: otozaned [--version | --scan BUNDLE | --scan-format clap|au|lv2|ladspa TARGET]\n\nRuns the Otozane audio service."
            ),
        }
        return;
    }
    if let Err(e) = run() {
        eprintln!("otozaned: {e}");
        std::process::exit(1);
    }
}

fn write_scan_result(
    result: Result<Vec<otozane_core::protocol::PluginInfo>, String>,
    out: Option<std::fs::File>,
) {
    let mut writer: Box<dyn Write> = match out {
        Some(file) => Box::new(file),
        None => Box::new(std::io::stdout()),
    };
    match result {
        Ok(list) => {
            let _ = writeln!(
                writer,
                "{}",
                serde_json::to_string(&list).unwrap_or_default()
            );
            let _ = writer.flush();
        }
        Err(error) => {
            let _ = writeln!(writer, "error: {error}");
            let _ = writer.flush();
            std::process::exit(1);
        }
    }
}

fn scan_helper(
    path_index: usize,
    scan: impl FnOnce(&std::path::Path) -> Result<Vec<otozane_core::protocol::PluginInfo>, String>,
) {
    let out = otozane_plugins::isolate_scanner_stdout();
    let path = std::env::args_os()
        .nth(path_index)
        .map(std::path::PathBuf::from);
    let result = path
        .ok_or_else(|| "missing plugin path".into())
        .and_then(|path| scan(&path));
    write_scan_result(result, out);
}

fn scan_target_helper(
    target_index: usize,
    scan: impl FnOnce(&str) -> Result<Vec<otozane_core::protocol::PluginInfo>, String>,
) {
    let out = otozane_plugins::isolate_scanner_stdout();
    let target = std::env::args().nth(target_index);
    let result = target
        .ok_or_else(|| "missing plugin target".into())
        .and_then(|target| scan(&target));
    write_scan_result(result, out);
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let path = protocol::socket_path();
    // The connect check alone is racy: two starting processes can both remove
    // and bind the socket, leaving one unreachable. The lock is authoritative.
    let _instance = instance_lock(&path.with_extension("lock"))?;
    if UnixStream::connect(&path).is_ok() {
        return Err(format!("already running ({})", path.display()).into());
    }
    let _ = std::fs::remove_file(&path);
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;

    #[cfg(target_os = "linux")]
    let executable = std::env::current_exe()?;
    #[cfg(target_os = "linux")]
    backend::start_virtual_microphone();

    let mut state = State::Active(Box::new(start_processing()?));
    let (sender, commands) = mpsc::sync_channel(64);
    let sender = Arc::new(CommandSender {
        sender: Mutex::new(Some(sender)),
        space: Condvar::new(),
    });
    let listener_sender = sender.clone();
    eprintln!(
        "otozaned {} listening on {}",
        env!("CARGO_PKG_VERSION"),
        path.display()
    );
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let sender = listener_sender.clone();
            std::thread::spawn(move || {
                if let Err(e) = serve(conn, &sender) {
                    eprintln!("client error: {e}");
                }
            });
        }
    });

    // Keep service commands, plugin callbacks and resource reclamation on the
    // main thread. Socket reads and writes stay on the connection threads.
    #[cfg(target_os = "linux")]
    let mut checked = Instant::now();
    let mut next_tick = Instant::now();
    let final_reply = loop {
        if Instant::now() >= next_tick {
            let Some(wait) = state.tick() else { break None };
            next_tick = Instant::now() + wait;
            #[cfg(target_os = "linux")]
            if checked.elapsed() >= Duration::from_secs(1) {
                // A package can remove the executable while the service is running.
                if !executable.exists() {
                    break None;
                }
                checked = Instant::now();
            }
        }
        let command =
            match commands.recv_timeout(next_tick.saturating_duration_since(Instant::now())) {
                Ok(command) => command,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => break None,
            };
        sender.notify_space();
        if matches!(command.request, Request::Start | Request::Shutdown) {
            next_tick = Instant::now();
        }
        let response = state.handle(command.request);
        let _ = command.reply.send(response);
        if matches!(state, State::Exiting) {
            break Some(command.written);
        }
    };
    finish_commands(&sender, &commands, final_reply);
    drop(state);
    otozane_plugins::clap::collect_retired();
    let _ = std::fs::remove_file(&path);
    Ok(())
}

/// Holds an exclusive lock for the process lifetime. The OS releases it on
/// exit, so a crashed service never leaves a stale lock behind.
fn instance_lock(path: &std::path::Path) -> std::io::Result<std::fs::File> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    let file = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .truncate(false)
        .open(path)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(std::fs::TryLockError::WouldBlock) => Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "another instance is running",
        )),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

fn start_processing() -> Result<Service, Box<dyn std::error::Error>> {
    let store = store::Store::new(store::config_dir());
    let mut settings = store.load_settings();
    settings.channels = settings.channels.clamp(1, 2);
    if let Some(rate) = settings.input_sample_rate
        && !otozane_core::config::INPUT_SAMPLE_RATES.contains(&rate)
    {
        eprintln!("unsupported input_sample_rate '{rate}'; using automatic");
        settings.input_sample_rate = None;
    }
    if let Err(e) = store::validate_name(&settings.active_profile) {
        // A bad name makes every profile save fail; recover with a known one.
        eprintln!(
            "active profile '{}' is invalid ({e}); using Default",
            settings.active_profile
        );
        settings.active_profile = "Default".into();
    }
    let profile = match store.load_profile(&settings.active_profile) {
        Ok(p) => p,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            eprintln!(
                "profile '{}' not found; using defaults",
                settings.active_profile
            );
            Profile::default()
        }
        Err(e) => {
            // Move the unreadable file aside so the default chain is not saved
            // over it; without a backup, continuing would destroy the original.
            store
                .backup_profile(&settings.active_profile)
                .map_err(|b| {
                    format!(
                        "profile '{}' is unreadable ({e}) and could not be moved aside: {b}",
                        settings.active_profile
                    )
                })?;
            eprintln!(
                "profile '{}' unreadable ({e}); moved aside; using defaults",
                settings.active_profile
            );
            Profile::default()
        }
    };

    let (ctl, eng) = engine::new(SAMPLE_RATE as f32, settings.channels as usize);
    ctl.shared
        .processing_enabled
        .store(settings.processing_enabled, Ordering::Relaxed);
    #[cfg(target_os = "linux")]
    let backend = backend::Backend::start(
        eng,
        settings.input_device.clone(),
        settings.channels as usize,
    );
    #[cfg(target_os = "macos")]
    let backend = backend::Backend::start(
        eng,
        settings.input_device.clone(),
        settings.input_sample_rate,
    );
    let mut svc = Service::new(ctl, backend, store, settings);
    // Also makes sure the active profile exists on disk.
    svc.apply_chain(profile.chain)?;
    if !svc.store.dir().join(PLUGIN_CACHE_FILE).exists() {
        svc.start_scan();
    }
    Ok(svc)
}

impl State {
    fn handle(&mut self, req: Request) -> Response {
        match self {
            Self::Active(svc) => {
                let shutdown = req == Request::Shutdown;
                let response = svc.handle(req);
                if shutdown {
                    #[cfg(target_os = "linux")]
                    let next = if svc.settings.stop_on_close {
                        Self::Holding
                    } else {
                        Self::Exiting
                    };
                    #[cfg(target_os = "macos")]
                    let next = Self::Exiting;
                    *self = next;
                    otozane_plugins::clap::collect_retired();
                }
                response
            }
            #[cfg(target_os = "linux")]
            Self::Holding if req == Request::Start => match start_processing() {
                Ok(svc) => {
                    *self = Self::Active(Box::new(svc));
                    Response::Ok
                }
                Err(e) => Response::Error {
                    message: e.to_string(),
                },
            },
            #[cfg(target_os = "linux")]
            Self::Holding => Response::Stopped,
            Self::Exiting => Response::Stopped,
        }
    }
}

fn serve(conn: UnixStream, sender: &CommandSender) -> std::io::Result<()> {
    let mut writer = conn.try_clone()?;
    let mut reader = BufReader::new(conn);
    loop {
        let mut line = String::new();
        let n = (&mut reader).take(MAX_LINE).read_line(&mut line)?;
        if n == 0 {
            return Ok(());
        }
        if !line.ends_with('\n') {
            return Err(std::io::Error::other("request too long"));
        }
        match serde_json::from_str::<Request>(&line) {
            Ok(request) => {
                let (reply, response) = mpsc::channel();
                let (written, acknowledgment) = mpsc::channel();
                let response = if sender.send(Command {
                    request,
                    reply,
                    written: acknowledgment,
                }) {
                    response.recv().unwrap_or(Response::Stopped)
                } else {
                    Response::Stopped
                };
                let result = write_response(&mut writer, &response);
                let _ = written.send(());
                result?;
            }
            Err(e) => write_response(
                &mut writer,
                &Response::Error {
                    message: format!("invalid request: {e}"),
                },
            )?,
        }
    }
}

fn write_response(writer: &mut UnixStream, response: &Response) -> std::io::Result<()> {
    let mut out = serde_json::to_string(response)?;
    out.push('\n');
    writer.write_all(out.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queued_status_receives_stopped_when_service_exits() {
        let (sender, commands) = mpsc::sync_channel(1);
        let sender = Arc::new(CommandSender {
            sender: Mutex::new(Some(sender)),
            space: Condvar::new(),
        });
        let (mut client, connection) = UnixStream::pair().unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let connection_sender = sender.clone();
        let server = std::thread::spawn(move || serve(connection, &connection_sender));
        client.write_all(b"{\"cmd\":\"status\"}\n").unwrap();

        // Observe the request from the socket, then queue it behind shutdown.
        let queued = commands.recv_timeout(Duration::from_secs(2)).unwrap();
        assert_eq!(queued.request, Request::Status);
        assert!(sender.send(queued));
        finish_commands(&sender, &commands, None);

        let mut reader = BufReader::new(client);
        let mut reply = String::new();
        reader.read_line(&mut reply).unwrap();
        assert_eq!(
            serde_json::from_str::<Response>(&reply).unwrap(),
            Response::Stopped
        );

        let (reply, _) = mpsc::channel();
        let (_, written) = mpsc::channel();
        assert!(!sender.send(Command {
            request: Request::Status,
            reply,
            written
        }));
        drop(reader);
        server.join().unwrap().unwrap();
    }

    #[test]
    fn a_second_instance_cannot_take_the_lock() {
        let dir = std::env::temp_dir().join(format!("otozane-lock-{}", std::process::id()));
        let path = dir.join("otozane.lock");
        let first = instance_lock(&path).unwrap();
        assert!(instance_lock(&path).is_err());
        drop(first);
        assert!(instance_lock(&path).is_ok());
        let _ = std::fs::remove_dir_all(dir);
    }
}
