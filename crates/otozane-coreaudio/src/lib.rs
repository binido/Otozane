//! Core Audio backend: captures the selected microphone, runs the engine in
//! its input callback and plays the result into the Otozane Microphone driver
//! (packaging/macos/driver), which
//! applications record from as a microphone.
//!
//! Devices are polled once a second. Streams at rates other than 48 kHz are
//! resampled on the way in (capture) and out (monitor). The driver runs at 48 kHz.

#![cfg(target_os = "macos")]

use capture::CaptureResampler;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
pub use otozane_core::backend::{CaptureState, Counters, Device, Status};
use otozane_core::backend::{STEREO, auto_input, push_stereo};
use otozane_core::engine::Engine;
use playback::{OutputRing, Playback};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

mod capture;
mod playback;

const RATE: u32 = otozane_core::SAMPLE_RATE;
/// UID of the Otozane Microphone device, which apps record from. Never offered as an input.
const OUTPUT_UID: &str = "OtozaneMicrophone_UID";
/// Fade-in applied when a capture stream starts (20 ms).
const FADE_IN_FRAMES: usize = 960;
/// Output ring capacity (0.5 s). Excess is discarded, so this bounds memory, not latency.
const RING_FRAMES: usize = 24_000;
/// Input frames resampled per step. Bounds the scratch buffer for rates down to 8 kHz.
const CHUNK_FRAMES: usize = 1024;
const SCRATCH_FRAMES: usize = CHUNK_FRAMES * RATE as usize / 8000 + 2;
/// Settle window after Core Audio device reconfiguration notifications before
/// rebuilding output or monitor streams. `HALS_PlugInDevice::HandlePlugIn_RequestConfigChange`
/// pauses and restarts device IO over ~150-400 ms (for example when Voice
/// Processing / VPAU attaches or detaches an aggregate device).
const RECONFIG_DEBOUNCE: Duration = Duration::from_millis(500);
/// Longer settle window for capture streams. When Voice Processing / VPAU
/// configures an aggregate device on macOS, it ducks duplex hardware via
/// `AudioDeviceDuck` across both physical-input and virtual-mic config changes.
/// Starting Core Audio input IO on a duplex device while another process has
/// ducked it permanently latches the input IO work loop at ~-30 dB until
/// capture is restarted after unducking.
const CAPTURE_RECONFIG_DEBOUNCE: Duration = Duration::from_millis(1500);

/// Id of the virtual microphone. The service rejects it as an input.
pub fn virtual_node_name() -> &'static str {
    OUTPUT_UID
}

enum Command {
    SetInput(Option<String>),
    SetInputSampleRate(Option<u32>),
    SetMuted(bool),
    SetMonitor(bool),
    Quit,
}

/// State touched by the input callback, which only uses `try_lock`.
struct RtState {
    engine: Engine,
    out: rtrb::Producer<f32>,
    /// Feeds the monitor stream, written only while `Shared::monitor_on`.
    monitor: rtrb::Producer<f32>,
}

#[derive(Clone)]
struct Shared {
    rt: Arc<Mutex<RtState>>,
    out_rx: Arc<Mutex<OutputRing>>,
    monitor_rx: Arc<Mutex<rtrb::Consumer<f32>>>,
    monitor_on: Arc<AtomicBool>,
    status: Arc<Mutex<Status>>,
    counters: Arc<Counters>,
}

pub struct Backend {
    tx: Sender<Command>,
    thread: Option<JoinHandle<()>>,
    pub status: Arc<Mutex<Status>>,
    pub counters: Arc<Counters>,
}

impl Backend {
    /// Starts the backend thread. `input` is the device UID of the
    /// microphone to capture, or `None` to follow the system default.
    /// `input_sample_rate` optionally requests a specific physical input rate.
    pub fn start(engine: Engine, input: Option<String>, input_sample_rate: Option<u32>) -> Self {
        let status = Arc::new(Mutex::new(Status::default()));
        let counters = Arc::new(Counters::default());
        let (out_tx, out_rx) = rtrb::RingBuffer::new(RING_FRAMES * STEREO);
        let (mon_tx, mon_rx) = rtrb::RingBuffer::new(RING_FRAMES * STEREO);
        let shared = Shared {
            rt: Arc::new(Mutex::new(RtState {
                engine,
                out: out_tx,
                monitor: mon_tx,
            })),
            out_rx: Arc::new(Mutex::new(OutputRing::new(out_rx))),
            monitor_rx: Arc::new(Mutex::new(mon_rx)),
            monitor_on: Arc::default(),
            status: status.clone(),
            counters: counters.clone(),
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("otozane-coreaudio".into())
            .spawn(move || run(shared, rx, input, input_sample_rate))
            .expect("failed to spawn Core Audio thread");
        Self {
            tx,
            thread: Some(thread),
            status,
            counters,
        }
    }

    /// Switches the captured microphone. Takes effect asynchronously.
    pub fn set_input(&self, input: Option<String>) {
        let _ = self.tx.send(Command::SetInput(input));
    }

    /// Switches the preferred physical input sample rate (`None` = device default).
    pub fn set_input_sample_rate(&self, sample_rate: Option<u32>) {
        let _ = self.tx.send(Command::SetInputSampleRate(sample_rate));
    }

    /// Stops or resumes capture. While muted the virtual microphone receives silence.
    pub fn set_muted(&self, muted: bool) {
        let _ = self.tx.send(Command::SetMuted(muted));
    }

    /// Plays the processed microphone to the system default output.
    pub fn set_monitor(&self, on: bool) {
        let _ = self.tx.send(Command::SetMonitor(on));
    }
}

impl Drop for Backend {
    fn drop(&mut self) {
        let _ = self.tx.send(Command::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Holds an `NSProcessInfo` latency-critical activity while audio capture is active,
/// preventing App Nap and timer coalescing during prolonged silence or backgrounded UI.
struct ActivityGuard {
    token:
        objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2_foundation::NSObjectProtocol>>,
}

impl ActivityGuard {
    fn begin() -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};

        let info = NSProcessInfo::processInfo();
        let options = NSActivityOptions::UserInitiatedAllowingIdleSystemSleep
            | NSActivityOptions::LatencyCritical;
        let reason = NSString::from_str("Real-time microphone audio processing");
        let token = info.beginActivityWithOptions_reason(options, &reason);
        Self { token }
    }
}

impl Drop for ActivityGuard {
    fn drop(&mut self) {
        let info = objc2_foundation::NSProcessInfo::processInfo();
        // SAFETY: `self.token` was returned by `beginActivityWithOptions_reason`
        // on `NSProcessInfo::processInfo()` and is ended exactly once on drop.
        unsafe { info.endActivity(&self.token) };
    }
}

/// Minimum cooldown before a retired `WatchSlot` can be reused by a new stream.
const WATCH_SLOT_COOLDOWN: Duration = Duration::from_secs(5);

struct WatchSlot {
    /// Device currently bound to this slot, or `kAudioObjectUnknown` while retired.
    active_device: AtomicU32,
    generation: AtomicU64,
}

/// Pool of process-lifetime atomic slots for Core Audio property listeners.
///
/// Core Audio dispatches listener notifications asynchronously and can invoke a
/// callback already queued before `AudioObjectRemovePropertyListener` returns.
/// Backing each listener's `inClientData` with a `'static` slot prevents
/// use-after-free across that teardown window; clearing `active_device` on
/// drop and cooling retired slots before reuse prevents stale callbacks from
/// signaling a replacement stream.
static WATCH_SLOTS: OnceLock<Mutex<VecDeque<(&'static WatchSlot, Instant)>>> = OnceLock::new();

fn acquire_watch_slot(device_id: objc2_core_audio::AudioDeviceID) -> &'static WatchSlot {
    let pool = WATCH_SLOTS.get_or_init(|| Mutex::new(VecDeque::new()));
    let now = Instant::now();
    let slot = {
        let mut guard = pool.lock().unwrap_or_else(|e| e.into_inner());
        if guard.front().is_some_and(|(_, retired_at)| {
            now.saturating_duration_since(*retired_at) >= WATCH_SLOT_COOLDOWN
        }) {
            guard.pop_front().map(|(slot, _)| slot)
        } else {
            None
        }
    }
    .unwrap_or_else(|| {
        Box::leak(Box::new(WatchSlot {
            active_device: AtomicU32::new(objc2_core_audio::kAudioObjectUnknown),
            generation: AtomicU64::new(0),
        }))
    });
    slot.active_device.store(device_id, Ordering::Release);
    slot
}

fn release_watch_slot(slot: &'static WatchSlot, reusable: bool) {
    slot.active_device
        .store(objc2_core_audio::kAudioObjectUnknown, Ordering::Release);
    if !reusable {
        return;
    }
    let pool = WATCH_SLOTS.get_or_init(|| Mutex::new(VecDeque::new()));
    pool.lock()
        .unwrap_or_else(|e| e.into_inner())
        .push_back((slot, Instant::now()));
}

unsafe extern "C-unwind" fn on_device_changed(
    object_id: objc2_core_audio::AudioObjectID,
    _num_addresses: u32,
    _addresses: NonNull<objc2_core_audio::AudioObjectPropertyAddress>,
    client_data: *mut c_void,
) -> i32 {
    if !client_data.is_null() {
        // SAFETY: `client_data` comes from `acquire_watch_slot`, which hands
        // out a properly aligned `&'static WatchSlot` valid for the process
        // lifetime.
        let slot = unsafe { &*client_data.cast::<WatchSlot>() };
        if object_id != objc2_core_audio::kAudioObjectUnknown
            && slot.active_device.load(Ordering::Acquire) == object_id
        {
            slot.generation.fetch_add(1, Ordering::Release);
        }
    }
    0
}

/// Watches Core Audio device properties that indicate HAL reconfiguration or
/// abnormal IO interruption, which `cpal`'s built-in `DisconnectManager` does
/// not observe.
struct DeviceWatch {
    device_id: objc2_core_audio::AudioDeviceID,
    addresses: Vec<objc2_core_audio::AudioObjectPropertyAddress>,
    slot: &'static WatchSlot,
    initial_gen: u64,
}

impl DeviceWatch {
    fn new(uid: &str, scope: objc2_core_audio::AudioObjectPropertyScope) -> Option<Self> {
        let device_id = device_id_for_uid(uid)?;
        Self::for_device_id(device_id, scope)
    }

    fn for_device_id(
        device_id: objc2_core_audio::AudioDeviceID,
        scope: objc2_core_audio::AudioObjectPropertyScope,
    ) -> Option<Self> {
        use objc2_core_audio::*;

        if device_id == kAudioObjectUnknown {
            return None;
        }
        let slot = acquire_watch_slot(device_id);
        let initial_gen = slot.generation.load(Ordering::Acquire);
        let client_data = std::ptr::from_ref(slot).cast_mut().cast::<c_void>();
        let candidates = [
            AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyDeviceHasChanged,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            },
            AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyIOStoppedAbnormally,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            },
            AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyStreams,
                mScope: scope,
                mElement: kAudioObjectPropertyElementMain,
            },
            AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyStreamConfiguration,
                mScope: scope,
                mElement: kAudioObjectPropertyElementMain,
            },
            AudioObjectPropertyAddress {
                mSelector: kAudioDevicePropertyBufferFrameSize,
                mScope: kAudioObjectPropertyScopeGlobal,
                mElement: kAudioObjectPropertyElementMain,
            },
        ];

        let mut addresses = Vec::with_capacity(candidates.len());
        for addr in candidates {
            // SAFETY: `on_device_changed` is panic-free and only touches the
            // `'static` `WatchSlot` passed in `client_data`. Only addresses
            // whose registration returns `0` are recorded for removal on drop.
            let status = unsafe {
                AudioObjectAddPropertyListener(
                    device_id,
                    NonNull::from(&addr),
                    Some(on_device_changed),
                    client_data,
                )
            };
            if status == 0 {
                addresses.push(addr);
            }
        }
        if addresses.is_empty() {
            release_watch_slot(slot, true);
            return None;
        }
        Some(Self {
            device_id,
            addresses,
            slot,
            initial_gen,
        })
    }

    fn generation(&self) -> u64 {
        self.slot.generation.load(Ordering::Acquire)
    }
}

impl Drop for DeviceWatch {
    fn drop(&mut self) {
        use objc2_core_audio::{AudioObjectRemovePropertyListener, kAudioHardwareBadObjectError};

        // Mark retired first so any concurrent callback ignores this slot.
        self.slot
            .active_device
            .store(objc2_core_audio::kAudioObjectUnknown, Ordering::Release);
        let client_data = std::ptr::from_ref(self.slot).cast_mut().cast::<c_void>();
        let mut all_removed = true;
        for addr in &self.addresses {
            // SAFETY: Each `addr` was registered with `on_device_changed` and
            // `client_data` in `DeviceWatch::for_device_id`. Even if Core Audio
            // invokes a queued callback after removal, `self.slot` stays valid
            // for the process lifetime.
            let status = unsafe {
                AudioObjectRemovePropertyListener(
                    self.device_id,
                    NonNull::from(addr),
                    Some(on_device_changed),
                    client_data,
                )
            };
            if status != 0 && status != kAudioHardwareBadObjectError {
                all_removed = false;
            }
        }
        release_watch_slot(self.slot, all_removed);
    }
}

/// Debounces bursts of Core Audio reconfiguration notifications until HAL
/// finishes restarting device IO.
struct ReconfigDebounce {
    seen_gen: u64,
    pending_since: Option<Instant>,
    settle: Duration,
}

impl ReconfigDebounce {
    fn new(initial_gen: u64, settle: Duration) -> Self {
        Self {
            seen_gen: initial_gen,
            pending_since: None,
            settle,
        }
    }

    /// Records a newly observed notification generation and resets the settle
    /// timer. Returns `true` when the generation advanced.
    fn observe(&mut self, current_gen: u64, now: Instant) -> bool {
        if current_gen != self.seen_gen {
            self.seen_gen = current_gen;
            self.pending_since = Some(now);
            return true;
        }
        false
    }

    /// Extends an active settle window without arming an idle one.
    fn defer(&mut self, now: Instant) {
        if self.pending_since.is_some() {
            self.pending_since = Some(now);
        }
    }

    /// Returns `true` once a pending burst has stayed quiet for `self.settle`.
    fn is_ready(&mut self, now: Instant) -> bool {
        let Some(since) = self.pending_since else {
            return false;
        };
        if now.saturating_duration_since(since) >= self.settle {
            self.pending_since = None;
            return true;
        }
        false
    }
}

/// A running stream and the device it plays or records.
struct Running {
    uid: String,
    requested_rate: Option<u32>,
    /// True when the capture stream opened at a non-default requested rate.
    switched_rate: bool,
    /// Set by the error callback, for example when the device is unplugged.
    failed: Arc<AtomicBool>,
    /// Set once a debounced device-configuration change is ready to rebuild.
    needs_rebuild: bool,
    reconfig: ReconfigDebounce,
    /// Dropped before `_stream` so teardown does not notify our own watch.
    watch: Option<DeviceWatch>,
    _stream: cpal::Stream,
}

impl Running {
    fn observe_reconfigure(&mut self, now: Instant) -> bool {
        if self.needs_rebuild {
            return false;
        }
        let Some(watch) = &self.watch else {
            return false;
        };
        self.reconfig.observe(watch.generation(), now)
    }

    fn defer_reconfigure(&mut self, now: Instant) {
        if !self.needs_rebuild {
            self.reconfig.defer(now);
        }
    }

    fn ready_to_reconfigure(&mut self, now: Instant) -> bool {
        if self.needs_rebuild {
            return true;
        }
        if self.reconfig.is_ready(now) {
            self.needs_rebuild = true;
            return true;
        }
        false
    }

    fn alive_on(&self, uid: Option<&str>) -> bool {
        Some(self.uid.as_str()) == uid
            && !self.failed.load(Ordering::Relaxed)
            && !self.needs_rebuild
    }

    fn alive_capture(&self, uid: Option<&str>, desired_rate: Option<u32>) -> bool {
        self.alive_on(uid) && self.requested_rate == desired_rate
    }
}

struct Main {
    host: cpal::Host,
    shared: Shared,
    desired: Option<String>,
    desired_rate: Option<u32>,
    /// `(device_uid, desired_rate)` that opened at a non-default rate and then
    /// reported a terminal runtime error; cleared on device removal or settings change.
    failed_preferred_rate: Option<(String, u32)>,
    muted: bool,
    monitoring: bool,
    last_physical_default: Option<String>,
    capture: Option<Running>,
    output: Option<Running>,
    monitor: Option<Running>,
    activity: Option<ActivityGuard>,
}

fn run(
    shared: Shared,
    rx: Receiver<Command>,
    input: Option<String>,
    input_sample_rate: Option<u32>,
) {
    let mut m = Main {
        host: cpal::default_host(),
        shared,
        desired: input,
        desired_rate: input_sample_rate,
        failed_preferred_rate: None,
        muted: false,
        monitoring: false,
        last_physical_default: None,
        capture: None,
        output: None,
        monitor: None,
        activity: None,
    };
    let mut next_poll = Instant::now();
    let mut last_cycles = u64::MAX;
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(Command::SetInput(d)) => {
                m.desired = d;
                m.failed_preferred_rate = None;
            }
            Ok(Command::SetInputSampleRate(rate)) => {
                m.desired_rate = rate;
                m.failed_preferred_rate = None;
            }
            Ok(Command::SetMuted(on)) => m.muted = on,
            Ok(Command::SetMonitor(on)) => m.monitoring = on,
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => return,
            Err(RecvTimeoutError::Timeout) => {
                // Without input callbacks the engine is pumped with empty
                // blocks, so chain updates still apply and old chains are freed.
                let cycles = m.shared.counters.capture_cycles.load(Ordering::Relaxed);
                if cycles == last_cycles
                    && let Ok(mut rt) = m.shared.rt.try_lock()
                {
                    rt.engine.pump();
                }
                last_cycles = cycles;
                let now = Instant::now();
                if let Some(capture) = m.capture.as_mut() {
                    capture.observe_reconfigure(now);
                }
                let output_changed = m
                    .output
                    .as_mut()
                    .is_some_and(|s| s.observe_reconfigure(now));
                if let Some(monitor) = m.monitor.as_mut() {
                    monitor.observe_reconfigure(now);
                }
                // VPAU configures the physical device and then the virtual mic
                // under the same `AudioDeviceDuck` window. Defer a pending
                // capture rebuild whenever the virtual mic is still changing so
                // capture restarts after unducking.
                if output_changed && let Some(capture) = m.capture.as_mut() {
                    capture.defer_reconfigure(now);
                }
                let mut needs_reconcile = false;
                for stream in [&mut m.capture, &mut m.output, &mut m.monitor]
                    .into_iter()
                    .flatten()
                {
                    if stream.ready_to_reconfigure(now) || stream.failed.load(Ordering::Relaxed) {
                        needs_reconcile = true;
                    }
                }
                if !needs_reconcile && now < next_poll {
                    continue;
                }
            }
        }
        m.reconcile();
        next_poll = Instant::now() + Duration::from_secs(1);
    }
}

impl Main {
    /// Makes the streams match the device list, settings and mute state.
    fn reconcile(&mut self) {
        let devices = input_devices();
        let default = self
            .host
            .default_input_device()
            .and_then(|d| d.id().ok())
            .map(|id| id.id().to_string());

        if !self
            .output
            .as_ref()
            .is_some_and(|o| o.alive_on(Some(OUTPUT_UID)))
        {
            if let Some(o) = &self.output
                && o.needs_rebuild
                && !o.failed.load(Ordering::Relaxed)
            {
                eprintln!("virtual microphone: device configuration changed; rebuilding stream");
            }
            self.output = None;
            self.shared.out_rx.lock().unwrap().discard();
            self.output = find(self.host.output_devices(), OUTPUT_UID)
                .and_then(|d| log_err("virtual microphone", create_output(&d, &self.shared)));
        }
        let output_ready = self.output.is_some();

        let target = if self.muted || !output_ready {
            None
        } else if let Some(name) = &self.desired {
            devices
                .iter()
                .find(|d| &d.name == name)
                .map(|d| d.name.clone())
        } else {
            if devices
                .iter()
                .any(|d| !d.is_virtual && Some(&d.name) == default.as_ref())
            {
                self.last_physical_default = default.clone();
            }
            auto_input(
                devices.iter(),
                default.as_deref(),
                self.last_physical_default.as_deref(),
            )
        };

        if let Some((failed_uid, _)) = &self.failed_preferred_rate
            && !devices.iter().any(|d| &d.name == failed_uid)
        {
            self.failed_preferred_rate = None;
        }

        let capture_state = if self
            .capture
            .as_ref()
            .is_some_and(|c| c.alive_capture(target.as_deref(), self.desired_rate))
        {
            None
        } else {
            // If a stream running at a non-default preferred rate fails while the
            // device is still present, fall back to the device's default rate on
            // recovery instead of looping on the failing preference.
            if let Some(c) = &self.capture
                && c.failed.load(Ordering::Relaxed)
                && c.switched_rate
                && target.as_deref() == Some(c.uid.as_str())
                && let Some(rate) = c.requested_rate
            {
                eprintln!(
                    "capture: {rate} Hz stream failed on {}; falling back to device default rate",
                    c.uid
                );
                self.failed_preferred_rate = Some((c.uid.clone(), rate));
            }
            if let Some(c) = &self.capture
                && c.needs_rebuild
                && !c.failed.load(Ordering::Relaxed)
                && target.as_deref() == Some(c.uid.as_str())
            {
                eprintln!(
                    "capture: device configuration changed on {}; rebuilding stream",
                    c.uid
                );
            }
            // Drop the old stream first, the engine can only be driven by one.
            self.capture = None;
            self.shared
                .counters
                .capture_quantum
                .store(0, Ordering::Release);
            self.shared
                .counters
                .capture_sample_rate
                .store(0, Ordering::Relaxed);
            self.shared.out_rx.lock().unwrap().set_capturing(false);
            Some(match (&target, self.muted, output_ready) {
                (_, true, _) => CaptureState::Muted,
                (_, _, false) => {
                    CaptureState::Error("Otozane Microphone driver is not installed".into())
                }
                (None, ..) => CaptureState::WaitingForDevice(self.desired.clone()),
                (Some(uid), ..) => {
                    let try_rate = effective_capture_rate(
                        uid,
                        self.desired_rate,
                        self.failed_preferred_rate
                            .as_ref()
                            .map(|(u, r)| (u.as_str(), *r)),
                    );
                    match find(self.host.input_devices(), uid)
                        .ok_or_else(|| "device disappeared".to_string())
                        .and_then(|d| create_capture(&d, &self.shared, self.desired_rate, try_rate))
                    {
                        Ok(c) => {
                            self.capture = Some(c);
                            self.shared.out_rx.lock().unwrap().set_capturing(true);
                            CaptureState::Running(uid.clone())
                        }
                        Err(e) => CaptureState::Error(e),
                    }
                }
            })
        };
        if self.capture.is_some() {
            self.activity.get_or_insert_with(ActivityGuard::begin);
        } else {
            self.activity = None;
        }

        let out_uid = self
            .host
            .default_output_device()
            .and_then(|d| d.id().ok())
            .map(|id| id.id().to_string());
        let want_monitor = self.monitoring && out_uid.as_deref() != Some(OUTPUT_UID);
        if !want_monitor
            || !self
                .monitor
                .as_ref()
                .is_some_and(|m| m.alive_on(out_uid.as_deref()))
        {
            if want_monitor
                && let Some(mon) = &self.monitor
                && mon.needs_rebuild
                && !mon.failed.load(Ordering::Relaxed)
                && Some(mon.uid.as_str()) == out_uid.as_deref()
            {
                eprintln!(
                    "monitor: device configuration changed on {}; rebuilding stream",
                    mon.uid
                );
            }
            self.shared.monitor_on.store(false, Ordering::Relaxed);
            self.monitor = None;
            if want_monitor {
                self.monitor = self
                    .host
                    .default_output_device()
                    .and_then(|d| log_err("monitor", create_monitor(&d, &self.shared)));
                self.shared
                    .monitor_on
                    .store(self.monitor.is_some(), Ordering::Relaxed);
            }
        }

        let mut st = self.shared.status.lock().unwrap();
        st.devices = devices;
        st.virtual_source_ready = output_ready;
        if let Some(s) = capture_state {
            st.capture = s;
        }
    }
}

fn log_err<T>(what: &str, r: Result<T, String>) -> Option<T> {
    r.map_err(|e| eprintln!("{what}: {e}")).ok()
}

fn uid(d: &cpal::Device) -> Option<String> {
    d.id().ok().map(|id| id.id().to_string())
}

fn find(
    devices: Result<impl Iterator<Item = cpal::Device>, cpal::Error>,
    uid_: &str,
) -> Option<cpal::Device> {
    devices.ok()?.find(|d| uid(d).as_deref() == Some(uid_))
}

/// Microphones, without our own virtual microphone.
///
/// Queries Core Audio directly instead of `cpal::Device::description()` so the
/// 1 Hz poll does not enumerate every device's sample-rate and buffer-size
/// ranges on both scopes.
fn input_devices() -> Vec<Device> {
    use objc2_core_audio::{kAudioDevicePropertyDeviceUID, kAudioObjectPropertyName};

    all_device_ids()
        .into_iter()
        .filter(|&id| has_input_channels(id))
        .filter_map(|id| {
            let name = device_string_property(id, kAudioDevicePropertyDeviceUID)?;
            if name == OUTPUT_UID {
                return None;
            }
            let description = device_string_property(id, kAudioObjectPropertyName)
                .unwrap_or_else(|| name.clone());
            let is_virtual = is_virtual_device(id);
            Some(Device {
                name,
                description,
                is_virtual,
            })
        })
        .collect()
}

fn get_u32_property(
    object: objc2_core_audio::AudioObjectID,
    selector: objc2_core_audio::AudioObjectPropertySelector,
    qualifier: Option<&objc2_core_foundation::CFString>,
) -> Option<u32> {
    use objc2_core_audio::*;
    use objc2_core_foundation::CFString;

    let address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut value = 0u32;
    let mut size = size_of::<u32>() as u32;
    let q: *const CFString = qualifier.map_or(std::ptr::null(), |q| q);
    let (q_size, q_ptr) = match qualifier {
        Some(_) => (size_of::<*const CFString>() as u32, (&raw const q).cast()),
        None => (0, std::ptr::null()),
    };
    // SAFETY: Caller requests a UInt32-typed Core Audio property; when present,
    // the CFStringRef qualifier outlives the synchronous call.
    let status = unsafe {
        AudioObjectGetPropertyData(
            object,
            NonNull::from(&address),
            q_size,
            q_ptr,
            NonNull::from(&mut size),
            NonNull::from(&mut value).cast(),
        )
    };
    (status == 0 && size == size_of::<u32>() as u32).then_some(value)
}

fn device_id_for_uid(uid: &str) -> Option<objc2_core_audio::AudioDeviceID> {
    use objc2_core_audio::*;
    use objc2_core_foundation::CFString;

    let cf = CFString::from_str(uid);
    get_u32_property(
        kAudioObjectSystemObject as AudioObjectID,
        kAudioHardwarePropertyTranslateUIDToDevice,
        Some(&*cf),
    )
    .filter(|&id| id != kAudioObjectUnknown)
}

fn all_device_ids() -> Vec<objc2_core_audio::AudioDeviceID> {
    use objc2_core_audio::*;

    let address = AudioObjectPropertyAddress {
        mSelector: kAudioHardwarePropertyDevices,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = 0u32;
    // SAFETY: Queries the byte size of the `AudioDeviceID` array on the system
    // object; `size` is a valid out-parameter.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || size == 0 {
        return Vec::new();
    }
    let count = size as usize / size_of::<AudioDeviceID>();
    let mut ids = vec![0 as AudioDeviceID; count];
    let mut actual = (count * size_of::<AudioDeviceID>()) as u32;
    let Some(ptr) = NonNull::new(ids.as_mut_ptr()) else {
        return Vec::new();
    };
    // SAFETY: `ids` is initialized with `count` `AudioDeviceID` elements
    // matching `actual` bytes; we truncate to the reported written length.
    let status = unsafe {
        AudioObjectGetPropertyData(
            kAudioObjectSystemObject as AudioObjectID,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut actual),
            ptr.cast(),
        )
    };
    if status != 0 {
        return Vec::new();
    }
    ids.truncate(actual as usize / size_of::<AudioDeviceID>());
    ids
}

fn buffer_list_has_channels(bytes: &[u8]) -> bool {
    use objc2_core_audio_types::{AudioBuffer, AudioBufferList};

    let count_offset = std::mem::offset_of!(AudioBufferList, mNumberBuffers);
    if bytes.len() < count_offset + size_of::<u32>() {
        return false;
    }
    // SAFETY: Bounds checked above; `read_unaligned` avoids alignment
    // requirements on `bytes`.
    let n_buffers = unsafe {
        bytes
            .as_ptr()
            .add(count_offset)
            .cast::<u32>()
            .read_unaligned()
    } as usize;
    let buffers_offset = std::mem::offset_of!(AudioBufferList, mBuffers);
    let Some(end) = n_buffers
        .checked_mul(size_of::<AudioBuffer>())
        .and_then(|n| buffers_offset.checked_add(n))
    else {
        return false;
    };
    if end > bytes.len() {
        return false;
    }
    for i in 0..n_buffers {
        let offset = buffers_offset + i * size_of::<AudioBuffer>();
        // SAFETY: `offset + size_of::<AudioBuffer>() <= end <= bytes.len()`,
        // and `read_unaligned` handles arbitrary alignment.
        let buf = unsafe {
            bytes
                .as_ptr()
                .add(offset)
                .cast::<AudioBuffer>()
                .read_unaligned()
        };
        if buf.mNumberChannels > 0 {
            return true;
        }
    }
    false
}

fn has_input_channels(id: objc2_core_audio::AudioDeviceID) -> bool {
    use objc2_core_audio::*;

    let address = AudioObjectPropertyAddress {
        mSelector: kAudioDevicePropertyStreamConfiguration,
        mScope: kAudioObjectPropertyScopeInput,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut size = 0u32;
    // SAFETY: Queries the byte size of `AudioBufferList` for the device's
    // input scope.
    let status = unsafe {
        AudioObjectGetPropertyDataSize(
            id,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
        )
    };
    if status != 0 || (size as usize) < size_of::<u32>() {
        return false;
    }
    // 8-byte aligned backing buffer for `AudioBufferList`.
    let mut words = vec![0u64; (size as usize).div_ceil(size_of::<u64>())];
    let mut actual = size;
    let Some(ptr) = NonNull::new(words.as_mut_ptr()) else {
        return false;
    };
    // SAFETY: `words` has at least `actual` initialized writable bytes and
    // 8-byte alignment as required for `AudioBufferList`.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut actual),
            ptr.cast(),
        )
    };
    if status != 0 {
        return false;
    }
    let byte_len = (actual as usize).min(words.len() * size_of::<u64>());
    // SAFETY: `words` is initialized for `words.len() * size_of::<u64>()`
    // contiguous bytes.
    let bytes = unsafe { std::slice::from_raw_parts(words.as_ptr().cast::<u8>(), byte_len) };
    buffer_list_has_channels(bytes)
}

fn device_string_property(
    id: objc2_core_audio::AudioDeviceID,
    selector: objc2_core_audio::AudioObjectPropertySelector,
) -> Option<String> {
    use objc2_core_audio::*;
    use objc2_core_foundation::{CFRetained, CFString};

    let address = AudioObjectPropertyAddress {
        mSelector: selector,
        mScope: kAudioObjectPropertyScopeGlobal,
        mElement: kAudioObjectPropertyElementMain,
    };
    let mut cf: *const CFString = std::ptr::null();
    let mut size = size_of::<*const CFString>() as u32;
    // SAFETY: Both `kAudioDevicePropertyDeviceUID` and
    // `kAudioObjectPropertyName` write a +1 retained `CFStringRef` on success.
    let status = unsafe {
        AudioObjectGetPropertyData(
            id,
            NonNull::from(&address),
            0,
            std::ptr::null(),
            NonNull::from(&mut size),
            NonNull::from(&mut cf).cast(),
        )
    };
    if status != 0 || size != size_of::<*const CFString>() as u32 {
        return None;
    }
    // SAFETY: Core Audio follows the Create Rule for CFString properties;
    // `CFRetained::from_raw` takes ownership and releases on drop.
    NonNull::new(cf.cast_mut()).map(|ptr| unsafe { CFRetained::from_raw(ptr) }.to_string())
}

/// Whether the device is virtual or aggregate (BlackHole, Voice Enhancer,
/// multi-output devices). "Automatic" skips those.
fn is_virtual_device(id: objc2_core_audio::AudioDeviceID) -> bool {
    use objc2_core_audio::*;

    get_u32_property(id, kAudioDevicePropertyTransportType, None).is_some_and(|t| {
        t == kAudioDeviceTransportTypeVirtual || t == kAudioDeviceTransportTypeAggregate
    })
}

fn error_flag() -> (Arc<AtomicBool>, impl FnMut(cpal::Error) + Send + 'static) {
    let failed = Arc::new(AtomicBool::new(false));
    let f = failed.clone();
    // cpal delivers overload notifications on the real-time thread, so this
    // callback must not log or allocate. An xrun is transient; only terminal
    // errors retire the stream.
    (failed, move |e| {
        if e.kind() != cpal::ErrorKind::Xrun {
            f.store(true, Ordering::Relaxed);
        }
    })
}

fn play(
    stream: cpal::Stream,
    uid: String,
    scope: objc2_core_audio::AudioObjectPropertyScope,
    settle: Duration,
    requested_rate: Option<u32>,
    switched_rate: bool,
    failed: Arc<AtomicBool>,
) -> Result<Running, String> {
    stream.play().map_err(|e| e.to_string())?;
    let watch = DeviceWatch::new(&uid, scope);
    let initial_gen = watch.as_ref().map_or(0, |w| w.initial_gen);
    Ok(Running {
        uid,
        requested_rate,
        switched_rate,
        failed,
        needs_rebuild: false,
        reconfig: ReconfigDebounce::new(initial_gen, settle),
        watch,
        _stream: stream,
    })
}

/// Drops `desired_rate` for a device whose switched-rate stream already failed
/// at runtime so recovery opens at the device's default rate instead of looping.
fn effective_capture_rate(
    uid: &str,
    desired_rate: Option<u32>,
    failed_preferred: Option<(&str, u32)>,
) -> Option<u32> {
    let rate = desired_rate?;
    if failed_preferred == Some((uid, rate)) {
        None
    } else {
        Some(rate)
    }
}

/// Picks the capture rate to request: `desired_rate` if the device supports it,
/// otherwise the device's current `default_rate`.
fn select_capture_rate(
    default_rate: u32,
    desired_rate: Option<u32>,
    supported_ranges: impl IntoIterator<Item = (u32, u32)>,
) -> u32 {
    let Some(target) = desired_rate else {
        return default_rate;
    };
    if target == default_rate {
        return default_rate;
    }
    if supported_ranges
        .into_iter()
        .any(|(min, max)| target >= min && target <= max)
    {
        target
    } else {
        default_rate
    }
}

/// Estimated 48 kHz frames produced by one capture callback of `input_frames` at `sample_rate`.
fn expected_capture_quantum(input_frames: usize, sample_rate: u32) -> u32 {
    if input_frames == 0 || sample_rate == 0 {
        return 0;
    }
    ((input_frames as u64 * u64::from(RATE)).div_ceil(u64::from(sample_rate))) as u32
}

fn build_capture_stream(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    shared: &Shared,
    requested_rate: Option<u32>,
    switched_rate: bool,
) -> Result<Running, String> {
    let in_ch = config.channels as usize;
    let in_rate = config.sample_rate;
    let mut resampler = CaptureResampler::new(in_rate, RATE);
    let (rt, counters, monitor_on) = (
        shared.rt.clone(),
        shared.counters.clone(),
        shared.monitor_on.clone(),
    );
    let mut scratch = vec![0.0f32; SCRATCH_FRAMES * STEREO];
    let mut faded = 0usize;
    let (failed, on_error) = error_flag();
    let stream = device
        .build_input_stream::<f32, _, _>(
            config,
            move |data, _| {
                let Ok(mut rt) = rt.try_lock() else { return };
                // Publish the expected quantum before pushing into the output ring so
                // playback never primes against a stale zero quantum on startup.
                if counters.capture_quantum.load(Ordering::Relaxed) == 0 {
                    let est = expected_capture_quantum(data.len() / in_ch, in_rate);
                    if est > 0 {
                        counters.capture_quantum.store(est, Ordering::Release);
                    }
                }
                let mut quantum = 0;
                for chunk in data.chunks(CHUNK_FRAMES * in_ch) {
                    let mut frames = chunk
                        .chunks_exact(in_ch)
                        .map(|f| [f[0], f[(in_ch > 1) as usize]]);
                    let mut n = 0;
                    while n < SCRATCH_FRAMES
                        && let Some([l, r]) = resampler.next(|| frames.next())
                    {
                        scratch[2 * n] = l;
                        scratch[2 * n + 1] = r;
                        n += 1;
                    }
                    let ch = rt.engine.process_stereo_capture(&mut scratch[..n * STEREO]);
                    let samples = &mut scratch[..n * ch];
                    if faded < FADE_IN_FRAMES {
                        for frame in samples.chunks_exact_mut(ch) {
                            let g = (faded as f32 / FADE_IN_FRAMES as f32).min(1.0);
                            frame.iter_mut().for_each(|s| *s *= g);
                            faded += 1;
                        }
                    }
                    let pushed = push_stereo(&mut rt.out, samples, ch);
                    if pushed < n {
                        counters
                            .overrun_frames
                            .fetch_add((n - pushed) as u64, Ordering::Relaxed);
                    }
                    if monitor_on.load(Ordering::Relaxed) {
                        push_stereo(&mut rt.monitor, samples, ch);
                    }
                    quantum += n;
                }
                counters
                    .capture_quantum
                    .store(quantum as u32, Ordering::Release);
                counters.capture_cycles.fetch_add(1, Ordering::Relaxed);
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())?;
    let running = play(
        stream,
        uid(device).unwrap_or_default(),
        objc2_core_audio::kAudioObjectPropertyScopeInput,
        CAPTURE_RECONFIG_DEBOUNCE,
        requested_rate,
        switched_rate,
        failed,
    )?;
    shared
        .counters
        .capture_sample_rate
        .store(in_rate, Ordering::Relaxed);
    Ok(running)
}

fn create_capture(
    device: &cpal::Device,
    shared: &Shared,
    requested_rate: Option<u32>,
    try_rate: Option<u32>,
) -> Result<Running, String> {
    let default = device
        .default_input_config()
        .map_err(|e| e.to_string())?
        .config();
    let ranges: Vec<(u32, u32)> = device
        .supported_input_configs()
        .map(|it| {
            it.map(|r| (r.min_sample_rate(), r.max_sample_rate()))
                .collect()
        })
        .unwrap_or_default();
    let chosen_rate = select_capture_rate(default.sample_rate, try_rate, ranges);
    let switched = chosen_rate != default.sample_rate;
    let preferred = cpal::StreamConfig {
        sample_rate: chosen_rate,
        ..default
    };
    match build_capture_stream(device, preferred, shared, requested_rate, switched) {
        Ok(running) => Ok(running),
        Err(err) if switched => {
            eprintln!(
                "capture: could not switch input to {chosen_rate} Hz ({err}); using {} Hz",
                default.sample_rate
            );
            build_capture_stream(device, default, shared, requested_rate, false)
        }
        Err(err) => Err(err),
    }
}

/// Plays the output ring into the virtual microphone at 48 kHz.
fn create_output(device: &cpal::Device, shared: &Shared) -> Result<Running, String> {
    let config = cpal::StreamConfig {
        channels: STEREO as u16,
        sample_rate: RATE,
        buffer_size: cpal::BufferSize::Default,
    };
    let (rx, counters) = (shared.out_rx.clone(), shared.counters.clone());
    let mut playback = Playback::new();
    let (failed, on_error) = error_flag();
    let stream = device
        .build_output_stream::<f32, _, _>(
            config,
            move |out, _| {
                let frames = out.len() / STEREO;
                counters
                    .playback_quantum
                    .store(frames as u32, Ordering::Relaxed);
                let Ok(mut rx) = rx.try_lock() else {
                    let missing = playback.gap(out);
                    counters
                        .underrun_frames
                        .fetch_add(missing as u64, Ordering::Relaxed);
                    return;
                };
                let q = counters.capture_quantum.load(Ordering::Acquire) as usize;
                let (missing, skipped, left) = playback.render(&mut rx, out, q);
                counters
                    .underrun_frames
                    .fetch_add(missing as u64, Ordering::Relaxed);
                counters
                    .skipped_frames
                    .fetch_add(skipped as u64, Ordering::Relaxed);
                counters.ring_fill.store(left as u32, Ordering::Relaxed);
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())?;
    play(
        stream,
        OUTPUT_UID.into(),
        objc2_core_audio::kAudioObjectPropertyScopeOutput,
        RECONFIG_DEBOUNCE,
        None,
        false,
        failed,
    )
}

/// Plays the monitor ring to `device` at its own rate and channel count.
fn create_monitor(device: &cpal::Device, shared: &Shared) -> Result<Running, String> {
    let config = device
        .default_output_config()
        .map_err(|e| e.to_string())?
        .config();
    let out_ch = config.channels as usize;
    let mut resampler = Resampler::new(RATE, config.sample_rate);
    let (rx, counters) = (shared.monitor_rx.clone(), shared.counters.clone());
    let (failed, on_error) = error_flag();
    let stream = device
        .build_output_stream::<f32, _, _>(
            config,
            move |out, _| {
                let Ok(mut rx) = rx.try_lock() else {
                    out.fill(0.0);
                    return;
                };
                // Audio queued beyond this cycle plus one capture quantum is stale.
                let frames = out.len() / out_ch;
                let need = resampler.input_frames(frames);
                let keep = need + counters.capture_quantum.load(Ordering::Relaxed) as usize;
                let avail = rx.slots() / STEREO;
                if avail > keep + 256
                    && let Ok(c) = rx.read_chunk((avail - keep) * STEREO)
                {
                    c.commit_all();
                }
                let mut pop = || match (rx.pop(), rx.pop()) {
                    (Ok(l), Ok(r)) => [l, r],
                    _ => [0.0; 2],
                };
                for frame in out.chunks_exact_mut(out_ch) {
                    let [l, r] = resampler.next(|| Some(pop())).unwrap_or_default();
                    frame.fill(0.0);
                    frame[0] = l;
                    if out_ch > 1 {
                        frame[1] = r;
                    } else {
                        frame[0] = 0.5 * (l + r);
                    }
                }
            },
            on_error,
            None,
        )
        .map_err(|e| e.to_string())?;
    play(
        stream,
        uid(device).unwrap_or_default(),
        objc2_core_audio::kAudioObjectPropertyScopeOutput,
        RECONFIG_DEBOUNCE,
        None,
        false,
        failed,
    )
}

/// Streaming linear interpolation for playback clock matching and monitoring.
struct Resampler {
    step: f64,
    pos: f64,
    prev: [f32; 2],
    cur: [f32; 2],
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self {
            step: from as f64 / to as f64,
            pos: 1.0,
            prev: [0.0; 2],
            cur: [0.0; 2],
        }
    }

    /// Input frames needed to produce `out` frames.
    fn input_frames(&self, out: usize) -> usize {
        (self.pos + out as f64 * self.step).ceil() as usize
    }

    /// Returns the next output frame, pulling input as needed. Returns None
    /// when `pull` runs dry, the state then waits for more input.
    fn next(&mut self, mut pull: impl FnMut() -> Option<[f32; 2]>) -> Option<[f32; 2]> {
        while self.pos >= 1.0 {
            self.prev = self.cur;
            self.cur = pull()?;
            self.pos -= 1.0;
        }
        let t = self.pos as f32;
        let out = [0, 1].map(|i| self.prev[i] + (self.cur[i] - self.prev[i]) * t);
        self.pos += self.step;
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(from: u32, to: u32, input: &[f32]) -> Vec<f32> {
        let mut r = Resampler::new(from, to);
        let mut it = input.iter().map(|&s| [s, s]);
        std::iter::from_fn(|| r.next(|| it.next()).map(|f| f[0])).collect()
    }

    #[test]
    fn same_rate_passes_through_one_frame_late() {
        assert_eq!(run(48_000, 48_000, &[1.0, 2.0, 3.0]), [0.0, 1.0, 2.0]);
    }

    #[test]
    fn upsampling_interpolates_and_keeps_length_ratio() {
        assert_eq!(
            run(16_000, 48_000, &[3.0, 6.0]),
            [0.0, 1.0, 2.0, 3.0, 4.0, 5.0]
        );
        let out = run(44_100, 48_000, &vec![0.0; 44_100]);
        assert!((out.len() as i64 - 48_000).abs() <= 1, "{}", out.len());
    }

    #[test]
    fn capture_conversion_preserves_voice_band_and_rejects_images() {
        use std::f64::consts::TAU;

        let input: Vec<_> = (0..44_100)
            .map(|n| (TAU * 8_000.0 * f64::from(n) / 44_100.0).sin() as f32)
            .collect();
        let mut resampler = CaptureResampler::new(44_100, RATE);
        let mut out = Vec::new();
        for chunk in input.chunks(512) {
            let mut frames = chunk.iter().map(|&x| [x, -x]);
            while let Some([left, right]) = resampler.next(|| frames.next()) {
                assert_eq!(left, -right);
                out.push(left);
            }
        }
        assert!(out.len().abs_diff(RATE as usize) <= 1);
        let samples = &out[480..47_520];
        let amplitude = |hz: f64| {
            let (re, im) = samples
                .iter()
                .enumerate()
                .fold((0.0, 0.0), |(re, im), (n, &x)| {
                    let (sin, cos) = (TAU * hz * n as f64 / f64::from(RATE)).sin_cos();
                    (re + f64::from(x) * cos, im + f64::from(x) * sin)
                });
            20.0 * (2.0 * re.hypot(im) / samples.len() as f64).log10()
        };
        let voice = amplitude(8_000.0);
        let image = amplitude(11_900.0);
        eprintln!("8 kHz: {voice:.2} dBFS, 11.9 kHz image: {image:.2} dBFS");
        assert!(voice.abs() < 0.1 && image < -60.0);
    }

    #[test]
    fn select_capture_rate_uses_preferred_only_when_supported() {
        let ranges = [(44_100, 44_100), (48_000, 48_000), (96_000, 96_000)];
        assert_eq!(select_capture_rate(44_100, None, ranges), 44_100);
        assert_eq!(select_capture_rate(44_100, Some(48_000), ranges), 48_000);
        assert_eq!(select_capture_rate(48_000, Some(44_100), ranges), 44_100);
        // Bluetooth-style mic supporting only 16 kHz falls back to default.
        assert_eq!(
            select_capture_rate(16_000, Some(48_000), [(16_000, 16_000)]),
            16_000
        );
    }

    #[test]
    fn expected_capture_quantum_scales_input_block_to_48k() {
        assert_eq!(expected_capture_quantum(512, 48_000), 512);
        assert_eq!(expected_capture_quantum(512, 44_100), 558);
        assert_eq!(expected_capture_quantum(0, 48_000), 0);
    }

    #[test]
    fn effective_capture_rate_falls_back_after_runtime_failure_on_same_device() {
        assert_eq!(
            effective_capture_rate("dev-a", Some(48_000), None),
            Some(48_000)
        );
        assert_eq!(
            effective_capture_rate("dev-a", Some(48_000), Some(("dev-a", 48_000))),
            None
        );
        assert_eq!(
            effective_capture_rate("dev-a", Some(44_100), Some(("dev-a", 48_000))),
            Some(44_100)
        );
        assert_eq!(
            effective_capture_rate("dev-b", Some(48_000), Some(("dev-a", 48_000))),
            Some(48_000)
        );
    }

    #[test]
    fn reconfig_debounce_waits_for_burst_to_settle() {
        let t0 = Instant::now();
        let mut d = ReconfigDebounce::new(7, RECONFIG_DEBOUNCE);
        assert!(!d.observe(7, t0));
        assert!(!d.is_ready(t0));
        assert!(!d.is_ready(t0 + RECONFIG_DEBOUNCE * 2));

        // First notification starts the settle window.
        assert!(d.observe(8, t0));
        assert!(!d.is_ready(t0 + RECONFIG_DEBOUNCE - Duration::from_millis(1)));

        // A follow-up notification in the same burst resets the timer.
        let t1 = t0 + Duration::from_millis(300);
        assert!(d.observe(9, t1));
        assert!(!d.is_ready(t1 + RECONFIG_DEBOUNCE - Duration::from_millis(1)));
        assert!(d.is_ready(t1 + RECONFIG_DEBOUNCE));

        // Fires once per settled burst until generation advances again.
        assert!(!d.observe(9, t1 + RECONFIG_DEBOUNCE * 3));
        assert!(!d.is_ready(t1 + RECONFIG_DEBOUNCE * 3));

        let t2 = t1 + Duration::from_secs(2);
        assert!(d.observe(10, t2));
        assert!(d.is_ready(t2 + RECONFIG_DEBOUNCE));
    }

    #[test]
    fn reconfig_debounce_defer_extends_pending_capture_until_output_settles() {
        let t0 = Instant::now();
        let mut capture = ReconfigDebounce::new(1, CAPTURE_RECONFIG_DEBOUNCE);
        let mut output = ReconfigDebounce::new(1, RECONFIG_DEBOUNCE);

        // An output-only change never arms an idle capture rebuild.
        assert!(output.observe(2, t0));
        capture.defer(t0);
        assert!(!capture.is_ready(t0 + CAPTURE_RECONFIG_DEBOUNCE * 2));
        assert!(output.is_ready(t0 + RECONFIG_DEBOUNCE));

        // Simulate VPAU: physical capture changes first, then virtual mic changes
        // ~500 ms later while AudioDeviceDuck is still active.
        let t_cap = t0 + Duration::from_secs(5);
        assert!(capture.observe(2, t_cap));
        let t_out = t_cap + Duration::from_millis(520);
        assert!(output.observe(3, t_out));
        capture.defer(t_out);

        // Output settles after RECONFIG_DEBOUNCE; capture stays deferred past
        // its original deadline until CAPTURE_RECONFIG_DEBOUNCE after t_out.
        assert!(output.is_ready(t_out + RECONFIG_DEBOUNCE));
        assert!(!capture.is_ready(t_cap + CAPTURE_RECONFIG_DEBOUNCE));
        assert!(!capture.is_ready(t_out + CAPTURE_RECONFIG_DEBOUNCE - Duration::from_millis(1)));
        assert!(capture.is_ready(t_out + CAPTURE_RECONFIG_DEBOUNCE));

        // Deferring on the exact expiry tick still extends the window.
        let t_edge = t_out + Duration::from_secs(5);
        assert!(capture.observe(3, t_edge));
        let expiry = t_edge + CAPTURE_RECONFIG_DEBOUNCE;
        capture.defer(expiry);
        assert!(!capture.is_ready(expiry));
        assert!(capture.is_ready(expiry + CAPTURE_RECONFIG_DEBOUNCE));
    }

    #[test]
    fn buffer_list_has_channels_checks_bounds_and_channel_counts() {
        use objc2_core_audio_types::{AudioBuffer, AudioBufferList};

        assert!(!buffer_list_has_channels(&[]));
        assert!(!buffer_list_has_channels(&[0u8; 3]));

        let buffers_offset = std::mem::offset_of!(AudioBufferList, mBuffers);
        let build = |declared_count: u32, channel_counts: &[u32]| -> Vec<u8> {
            let mut bytes =
                vec![0u8; buffers_offset + channel_counts.len() * size_of::<AudioBuffer>()];
            let count_offset = std::mem::offset_of!(AudioBufferList, mNumberBuffers);
            bytes[count_offset..count_offset + 4].copy_from_slice(&declared_count.to_ne_bytes());
            for (i, &channels) in channel_counts.iter().enumerate() {
                let buf = AudioBuffer {
                    mNumberChannels: channels,
                    mDataByteSize: 0,
                    mData: std::ptr::null_mut(),
                };
                let start = buffers_offset + i * size_of::<AudioBuffer>();
                // SAFETY: `AudioBuffer` is plain data and `bytes` has room for it.
                let raw = unsafe {
                    std::slice::from_raw_parts(
                        std::ptr::from_ref(&buf).cast::<u8>(),
                        size_of::<AudioBuffer>(),
                    )
                };
                bytes[start..start + size_of::<AudioBuffer>()].copy_from_slice(raw);
            }
            bytes
        };

        assert!(!buffer_list_has_channels(&build(0, &[])));
        assert!(!buffer_list_has_channels(&build(u32::MAX, &[])));
        assert!(!buffer_list_has_channels(&build(2, &[2])));
        assert!(!buffer_list_has_channels(&build(2, &[0, 0])));
        assert!(buffer_list_has_channels(&build(2, &[0, 2])));
    }

    #[test]
    fn on_device_changed_filters_by_active_device_and_increments_generation() {
        use objc2_core_audio::{
            AudioObjectPropertyAddress, kAudioDevicePropertyDeviceHasChanged,
            kAudioObjectPropertyElementMain, kAudioObjectPropertyScopeGlobal, kAudioObjectUnknown,
        };

        let slot = WatchSlot {
            active_device: AtomicU32::new(42),
            generation: AtomicU64::new(10),
        };
        let addr = AudioObjectPropertyAddress {
            mSelector: kAudioDevicePropertyDeviceHasChanged,
            mScope: kAudioObjectPropertyScopeGlobal,
            mElement: kAudioObjectPropertyElementMain,
        };
        let client_data = std::ptr::from_ref(&slot).cast_mut().cast::<c_void>();

        // SAFETY: `addr` and `slot` are valid for the duration of these direct
        // callback calls.
        unsafe {
            assert_eq!(
                on_device_changed(42, 1, NonNull::from(&addr), client_data),
                0
            );
            assert_eq!(slot.generation.load(Ordering::Acquire), 11);

            // Different device ID is ignored.
            assert_eq!(
                on_device_changed(99, 1, NonNull::from(&addr), client_data),
                0
            );
            assert_eq!(slot.generation.load(Ordering::Acquire), 11);

            // Retired slot ignores all notifications.
            slot.active_device
                .store(kAudioObjectUnknown, Ordering::Release);
            assert_eq!(
                on_device_changed(42, 1, NonNull::from(&addr), client_data),
                0
            );
            assert_eq!(
                on_device_changed(kAudioObjectUnknown, 1, NonNull::from(&addr), client_data),
                0
            );
            assert_eq!(slot.generation.load(Ordering::Acquire), 11);

            // Null client data is ignored safely.
            assert_eq!(
                on_device_changed(42, 1, NonNull::from(&addr), std::ptr::null_mut()),
                0
            );
        }
    }

    #[test]
    fn input_devices_excludes_virtual_mic_and_matches_cpal() {
        use std::collections::BTreeSet;

        let host = cpal::default_host();
        for attempt in 0..5 {
            let direct_before = input_devices();
            assert!(direct_before.iter().all(|d| d.name != OUTPUT_UID));
            assert!(
                direct_before
                    .iter()
                    .all(|d| !d.name.is_empty() && !d.description.is_empty())
            );
            let Ok(cpal_list) = host.input_devices() else {
                return;
            };
            let cpal_uids: BTreeSet<_> = cpal_list
                .filter_map(|d| uid(&d))
                .filter(|id| id != OUTPUT_UID)
                .collect();
            let before_uids: BTreeSet<_> = direct_before.iter().map(|d| d.name.clone()).collect();
            let after_uids: BTreeSet<_> = input_devices().into_iter().map(|d| d.name).collect();
            if before_uids == after_uids {
                assert_eq!(before_uids, cpal_uids);
                return;
            }
            assert!(attempt < 4, "audio device topology never settled");
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    #[test]
    fn device_watch_registers_and_unregisters_cleanly_on_live_device() {
        let Some(&device_id) = all_device_ids().first() else {
            return;
        };
        let watch =
            DeviceWatch::for_device_id(device_id, objc2_core_audio::kAudioObjectPropertyScopeInput)
                .expect("expected at least one Core Audio property listener to register");
        assert!(!watch.addresses.is_empty());
        drop(watch);

        let watch2 =
            DeviceWatch::for_device_id(device_id, objc2_core_audio::kAudioObjectPropertyScopeInput)
                .expect("expected second watch to register cleanly");
        assert!(!watch2.addresses.is_empty());
    }
}
