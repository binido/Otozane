//! Native CLAP effects. The main thread owns each module, host and instance.
//! Only the bounded processing buffers and an audio lease travel to the engine.

mod audio;
mod module;
mod stream;

use crate::{Instance, PluginControl};
use clap_sys::ext::{
    audio_ports::*, audio_ports_config::*, latency::*, params::*, state::*, thread_check::*,
};
use clap_sys::host::clap_host;
use clap_sys::id::CLAP_INVALID_ID;
use clap_sys::plugin::clap_plugin;
use clap_sys::process::{clap_process, clap_process_status};
use clap_sys::version::CLAP_VERSION;
use module::Module;
use otozane_core::config::{PluginFormat, PluginRef};
use otozane_core::dsp::Delay;
use otozane_core::param::ParamDesc;
use otozane_core::protocol::PluginInfo;
use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, HashSet};
use std::ffi::{CStr, c_char, c_void};
use std::mem::MaybeUninit;
use std::path::{Path, PathBuf};
use std::ptr::{NonNull, null};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

const MAX_PARAMS: u32 = 1024;

pub(crate) fn default_dirs() -> Vec<PathBuf> {
    let relative = if cfg!(target_os = "macos") {
        "Library/Audio/Plug-Ins/CLAP"
    } else {
        ".clap"
    };
    let system = if cfg!(target_os = "macos") {
        "/Library/Audio/Plug-Ins/CLAP"
    } else {
        "/usr/lib/clap"
    };
    let mut dirs = Vec::new();
    dirs.extend(std::env::home_dir().map(|home| home.join(relative)));
    dirs.push(system.into());
    if let Some(paths) = std::env::var_os("CLAP_PATH") {
        dirs.extend(std::env::split_paths(&paths).filter(|path| path.is_absolute()));
    }
    dirs
}

pub(crate) fn find_bundles(root: &Path) -> Vec<PathBuf> {
    fn walk(root: &Path, depth: u8, seen: &mut HashSet<PathBuf>, bundles: &mut Vec<PathBuf>) {
        if depth == 0 || !root.canonicalize().is_ok_and(|path| seen.insert(path)) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(root) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            match path.extension().and_then(|ext| ext.to_str()) {
                Some("clap") => bundles.push(path),
                Some("vst3" | "lv2" | "component") => {}
                _ if path.is_dir() => walk(&path, depth - 1, seen, bundles),
                _ => {}
            }
        }
    }
    let mut bundles = Vec::new();
    if root.is_absolute() {
        walk(root, 8, &mut HashSet::new(), &mut bundles);
    }
    bundles
}

/// Called in the scanner subprocess, where loading and initialization can fail
/// without interrupting the audio service.
pub fn scan(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let module = Module::load(path)?;
    let mut plugins = Vec::new();
    let mut first_error = None;
    for descriptor in module.descriptors()? {
        let candidate =
            Native::new(module.clone(), &descriptor.id).and_then(|native| match native.layout(2) {
                Ok(_) => Ok(true),
                Err(_) if native.has_no_audio_ports() => Ok(false),
                Err(error) => Err(error),
            });
        match candidate {
            Ok(true) => {}
            Ok(false) => continue,
            Err(error) => {
                first_error.get_or_insert_with(|| format!("{}: {error}", descriptor.name));
                continue;
            }
        }
        let plugin = PluginRef {
            format: PluginFormat::Clap,
            path: path.display().to_string(),
            uid: descriptor.id.to_string_lossy().into_owned(),
            name: descriptor.name,
            vendor: descriptor.vendor,
        };
        plugins.push(PluginInfo {
            plugin,
            category: "Fx".into(),
        });
    }
    if plugins.is_empty()
        && let Some(error) = first_error
    {
        return Err(error);
    }
    Ok(plugins)
}

pub(crate) fn instantiate(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    values: &BTreeMap<String, f32>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    if !matches!(channels, 1 | 2) || !(1..=otozane_core::engine::MAX_BLOCK).contains(&max_block) {
        return Err("unsupported CLAP engine block size or channel count".into());
    }
    let module = Module::load(Path::new(&plugin.path))?;
    let descriptor = module
        .descriptors()?
        .into_iter()
        .find(|descriptor| descriptor.id.as_bytes() == plugin.uid.as_bytes())
        .ok_or("CLAP audio-effect descriptor not found")?;
    let mut native = Native::new(module, &descriptor.id)?;
    if let Some(state) = state {
        match native.state().and_then(|state| state.load) {
            Some(load) => stream::load(load, native.plugin(), state)?,
            None if !state.is_empty() => {
                return Err("CLAP effect has no state restore extension".into());
            }
            None => {}
        }
    }
    let native_channels = native.layout(channels)?;
    let Parameters {
        mappings: params,
        descriptions,
        initial,
    } = native.parameters(values)?;
    let process = native
        .plugin()
        .process
        .ok_or("missing CLAP process callback")?;
    let latency = native.activate(sample_rate, max_block)?;
    let lease = Arc::new(AudioLease {
        plugin: native.ptr,
        host: &*native.host,
        process,
        failed: AtomicBool::new(false),
    });
    native.audio = Arc::downgrade(&lease);
    let allocate_planes = || std::array::from_fn(|_| vec![0.0; max_block]);
    let audio = audio::Audio {
        lease,
        params: params.clone(),
        last: vec![f64::NAN; params.len()],
        events: Vec::with_capacity(params.len()),
        input: allocate_planes(),
        output: allocate_planes(),
        dry: std::array::from_fn(|_| Delay::new(latency)),
        delayed: allocate_planes(),
        channels: native_channels,
        latency,
        steady_time: 0,
    };
    Ok(Instance {
        processor: Box::new(audio),
        control: Box::new(Control {
            native: Some(native),
            params,
        }),
        params: descriptions,
        values: initial,
    })
}

struct HostData {
    main: libc::pthread_t,
    callback: AtomicBool,
    restart: AtomicBool,
}

thread_local! {
    static AUDIO_HOST: Cell<*const clap_host> = const { Cell::new(null()) };
    static RETIRED: RefCell<Retired> = const { RefCell::new(Retired(Vec::new())) };
}

fn audio_thread<T>(host: *const clap_host, call: impl FnOnce() -> T) -> T {
    AUDIO_HOST.with(|active| {
        let previous = active.replace(host);
        let result = call();
        active.set(previous);
        result
    })
}

static THREAD_CHECK: clap_host_thread_check = clap_host_thread_check {
    is_main_thread: Some(is_main_thread),
    is_audio_thread: Some(is_audio_thread),
};

unsafe fn host_data<'a>(host: *const clap_host) -> &'a HostData {
    // SAFETY: every host installed its own boxed HostData and keeps it alive until destroy.
    unsafe { &*(*host).host_data.cast::<HostData>() }
}

unsafe extern "C" fn is_main_thread(host: *const clap_host) -> bool {
    // SAFETY: the stored pthread belongs to the live host owner. pthread_self
    // and pthread_equal do not initialize Rust thread state on an audio callback.
    unsafe { libc::pthread_equal(host_data(host).main, libc::pthread_self()) != 0 }
}

unsafe extern "C" fn is_audio_thread(host: *const clap_host) -> bool {
    AUDIO_HOST.with(|active| active.get() == host)
}

unsafe extern "C" fn get_extension(_: *const clap_host, id: *const c_char) -> *const c_void {
    // SAFETY: CLAP passes a NUL-terminated extension ID.
    if !id.is_null() && unsafe { CStr::from_ptr(id) } == CLAP_EXT_THREAD_CHECK {
        return std::ptr::from_ref(&THREAD_CHECK).cast();
    }
    null()
}

unsafe extern "C" fn request_callback(host: *const clap_host) {
    unsafe { host_data(host) }
        .callback
        .store(true, Ordering::Release);
}

unsafe extern "C" fn request_restart(host: *const clap_host) {
    unsafe { host_data(host) }
        .restart
        .store(true, Ordering::Relaxed);
}

unsafe extern "C" fn request_process(_: *const clap_host) {
    // The host processes active slots continuously, including after CLAP_PROCESS_SLEEP.
}

struct AudioLease {
    plugin: NonNull<clap_plugin>,
    host: *const clap_host,
    process: unsafe extern "C" fn(*const clap_plugin, *const clap_process) -> clap_process_status,
    failed: AtomicBool,
}

// SAFETY: audio only calls through these immutable pointers from its one
// processor. Main-thread teardown waits for the lease to be released, and
// the only field shared with the main thread is an atomic status bit.
unsafe impl Send for AudioLease {}
unsafe impl Sync for AudioLease {}

struct Native {
    ptr: NonNull<clap_plugin>,
    host: Box<clap_host>,
    host_data: Box<HostData>,
    _module: Rc<Module>,
    audio: Weak<AudioLease>,
    active: bool,
    processing: bool,
}

impl Native {
    fn new(module: Rc<Module>, id: &CStr) -> Result<Self, String> {
        let mut host_data = Box::new(HostData {
            // SAFETY: reading the current POSIX thread does not allocate.
            main: unsafe { libc::pthread_self() },
            callback: AtomicBool::new(false),
            restart: AtomicBool::new(false),
        });
        let host = Box::new(clap_host {
            clap_version: CLAP_VERSION,
            host_data: std::ptr::from_mut(&mut *host_data).cast(),
            name: c"Otozane".as_ptr(),
            vendor: c"Otozane".as_ptr(),
            url: c"https://github.com/binido/Otozane".as_ptr(),
            version: c"1".as_ptr(),
            get_extension: Some(get_extension),
            request_callback: Some(request_callback),
            request_restart: Some(request_restart),
            request_process: Some(request_process),
        });
        let ptr = module.create(&host, id)?;
        let native = Self {
            ptr,
            host,
            host_data,
            _module: module,
            audio: Weak::new(),
            active: false,
            processing: false,
        };
        if native.plugin().destroy.is_none() {
            // A malformed library has made it impossible to release the instance.
            // Keep its host and executable alive rather than invalidating plugin pointers.
            std::mem::forget(native);
            return Err("missing CLAP destroy callback".into());
        }
        let init = native.plugin().init.ok_or("missing CLAP init callback")?;
        // SAFETY: the plugin, module and host are live on their main thread.
        if !unsafe { init(native.plugin()) } {
            return Err("CLAP effect initialization failed".into());
        }
        Ok(native)
    }

    fn plugin(&self) -> &clap_plugin {
        // SAFETY: the ABI object remains valid until our destroy callback.
        unsafe { self.ptr.as_ref() }
    }

    unsafe fn extension<T>(&self, id: &CStr) -> Option<&T> {
        let get = self.plugin().get_extension?;
        // SAFETY: the caller pairs the extension ID with its CLAP ABI type.
        unsafe { get(self.plugin(), id.as_ptr()).cast::<T>().as_ref() }
    }

    fn state(&self) -> Option<&clap_plugin_state> {
        // SAFETY: the state ID selects the CLAP state extension.
        unsafe { self.extension(CLAP_EXT_STATE) }
    }

    fn has_no_audio_ports(&self) -> bool {
        // SAFETY: this inactive instance uses the matching port extension on its main thread.
        let ports = unsafe { self.extension::<clap_plugin_audio_ports>(CLAP_EXT_AUDIO_PORTS) };
        ports.is_none_or(|ports| {
            ports.count.is_some_and(|count| unsafe {
                count(self.plugin(), true) == 0 && count(self.plugin(), false) == 0
            })
        })
    }

    fn port_channels(&self) -> Option<usize> {
        // SAFETY: the audio ports ID selects this extension. All calls are on the
        // main thread and prepared before activation, with writable output structs.
        unsafe {
            let ports: &clap_plugin_audio_ports = self.extension(CLAP_EXT_AUDIO_PORTS)?;
            let count = ports.count?;
            let get = ports.get?;
            let mut numbers = [0; 2];
            for (slot, is_input) in numbers.iter_mut().zip([true, false]) {
                if count(self.plugin(), is_input) != 1 {
                    return None;
                }
                let mut info = MaybeUninit::zeroed();
                if !get(self.plugin(), 0, is_input, info.as_mut_ptr()) {
                    return None;
                }
                *slot = info.assume_init().channel_count as usize;
            }
            (numbers[0] == numbers[1] && matches!(numbers[0], 1 | 2)).then_some(numbers[0])
        }
    }

    fn layout(&self, desired: usize) -> Result<usize, String> {
        let current = self.port_channels();
        if current == Some(desired) {
            return Ok(desired);
        }
        // SAFETY: the config extension is optional. Its calls run before activation
        // and any selected config is checked again using the actual port list.
        let config: Option<&clap_plugin_audio_ports_config> =
            unsafe { self.extension(CLAP_EXT_AUDIO_PORTS_CONFIG) };
        if let Some(config) = config
            && let (Some(count), Some(get), Some(select)) =
                (config.count, config.get, config.select)
        {
            let mut preferred = None;
            let mut fallback = None;
            for index in 0..unsafe { count(self.plugin()) }.min(128) {
                let mut info = MaybeUninit::zeroed();
                if !unsafe { get(self.plugin(), index, info.as_mut_ptr()) } {
                    continue;
                }
                let info = unsafe { info.assume_init() };
                if info.input_port_count == 1
                    && info.output_port_count == 1
                    && info.has_main_input
                    && info.has_main_output
                    && info.main_input_channel_count == info.main_output_channel_count
                    && matches!(info.main_input_channel_count, 1 | 2)
                {
                    if info.main_input_channel_count as usize == desired {
                        preferred = Some(info.id);
                        break;
                    }
                    fallback = Some(info.id);
                }
            }
            if let Some(id) = preferred.or_else(|| current.is_none().then_some(fallback).flatten())
            {
                // A failed selection leaves the previous layout in place.
                unsafe { select(self.plugin(), id) };
            }
        }
        self.port_channels().ok_or_else(|| {
            "unsupported CLAP layout: requires one matching mono or stereo input and output".into()
        })
    }

    fn activate(&mut self, rate: f32, block: usize) -> Result<usize, String> {
        let activate = self
            .plugin()
            .activate
            .ok_or("missing CLAP activate callback")?;
        self.plugin()
            .deactivate
            .ok_or("missing CLAP deactivate callback")?;
        let start = self
            .plugin()
            .start_processing
            .ok_or("missing CLAP start_processing callback")?;
        self.plugin()
            .stop_processing
            .ok_or("missing CLAP stop_processing callback")?;
        // SAFETY: configuration is complete, the plugin is inactive and we are on its main thread.
        if !unsafe { activate(self.plugin(), rate as f64, 1, block as u32) } {
            return Err("CLAP activation failed".into());
        }
        self.active = true;
        // SAFETY: the extension is read from the active instance on its main thread.
        let latency = unsafe { self.extension::<clap_plugin_latency>(CLAP_EXT_LATENCY) }
            .and_then(|ext| ext.get)
            .map_or(0, |get| unsafe { get(self.plugin()) }) as usize;
        if latency > rate as usize {
            return Err(format!(
                "CLAP latency of {latency} frames exceeds one second"
            ));
        }
        // SAFETY: before publishing the lease the main thread can serve as the
        // symbolic audio thread. No callback can run concurrently.
        if !audio_thread(&*self.host, || unsafe { start(self.plugin()) }) {
            return Err("CLAP start_processing failed".into());
        }
        self.processing = true;
        Ok(latency)
    }

    fn parameters(&self, saved: &BTreeMap<String, f32>) -> Result<Parameters, String> {
        // SAFETY: parameter enumeration and inactive flush run on the main thread.
        let Some(ext): Option<&clap_plugin_params> = (unsafe { self.extension(CLAP_EXT_PARAMS) })
        else {
            return Ok(Parameters::default());
        };
        let count = ext.count.ok_or("missing CLAP parameter count")?;
        let get = ext.get_info.ok_or("missing CLAP parameter info")?;
        let count = unsafe { count(self.plugin()) };
        if count > MAX_PARAMS {
            return Err(format!(
                "CLAP effect reports more than {MAX_PARAMS} parameters"
            ));
        }
        let (mut params, mut descs, mut values, mut events) =
            (Vec::new(), Vec::new(), Vec::new(), Vec::new());
        let mut seen = HashSet::new();
        for index in 0..count {
            let mut info = MaybeUninit::zeroed();
            if !unsafe { get(self.plugin(), index, info.as_mut_ptr()) } {
                continue;
            }
            let info = unsafe { info.assume_init() };
            let span = info.max_value - info.min_value;
            if info.flags & (CLAP_PARAM_IS_HIDDEN | CLAP_PARAM_IS_READONLY | CLAP_PARAM_IS_BYPASS)
                != 0
                || info.id == CLAP_INVALID_ID
                || !span.is_finite()
                || span <= 0.0
                || !info.default_value.is_finite()
            {
                continue;
            }
            if !seen.insert(info.id) {
                return Err("CLAP effect repeats a parameter ID".into());
            }
            let stepped = info.flags & CLAP_PARAM_IS_STEPPED != 0;
            let param = Parameter {
                id: info.id,
                min: info.min_value,
                max: info.max_value,
                stepped,
            };
            let mut current = info.default_value;
            if let Some(get_value) = ext.get_value {
                let mut value = current;
                if unsafe { get_value(self.plugin(), info.id, &mut value) } && value.is_finite() {
                    current = value;
                }
            }
            let key = info.id.to_string();
            let initial = if let Some(&value) = saved.get(&key).filter(|value| value.is_finite()) {
                let value = value.clamp(0.0, 1.0);
                if info.flags & CLAP_PARAM_REQUIRES_PROCESS == 0 {
                    events.push(param.event(param.plain(value)));
                }
                value
            } else {
                param.normalize(current)
            };
            descs.push(ParamDesc {
                key,
                name: display_string(&info.name),
                min: 0.0,
                max: 1.0,
                default: param.normalize(info.default_value),
                steps: if stepped { span as u32 } else { 0 },
                unit: String::new(),
                log: false,
                choices: Vec::new(),
            });
            params.push(param);
            values.push(initial);
        }
        if let Some(flush) = ext.flush
            && !events.is_empty()
        {
            let mut events = events.as_slice();
            // SAFETY: this is an inactive instance on the main thread and the event
            // list is valid for this synchronous flush only.
            unsafe {
                flush(
                    self.plugin(),
                    &audio::input_events(&mut events),
                    &audio::OUTPUT_EVENTS,
                )
            };
        }
        Ok(Parameters {
            mappings: params,
            descriptions: descs,
            initial: values,
        })
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        // SAFETY: the process no longer holds a lease, so teardown has exclusive
        // audio-thread access. Deactivation and destruction are on the main thread.
        unsafe {
            if self.processing {
                audio_thread(&*self.host, || {
                    self.plugin().stop_processing.unwrap()(self.plugin())
                });
            }
            if self.active {
                self.plugin().deactivate.unwrap()(self.plugin());
            }
            self.plugin().destroy.unwrap()(self.plugin());
        }
    }
}

#[derive(Default)]
struct Parameters {
    mappings: Vec<Parameter>,
    descriptions: Vec<ParamDesc>,
    initial: Vec<f32>,
}

#[derive(Clone)]
struct Parameter {
    id: u32,
    min: f64,
    max: f64,
    stepped: bool,
}

impl Parameter {
    fn plain(&self, normalized: f32) -> f64 {
        let value = self.min + normalized.clamp(0.0, 1.0) as f64 * (self.max - self.min);
        if self.stepped {
            value.round().clamp(self.min, self.max)
        } else {
            value
        }
    }

    fn normalize(&self, value: f64) -> f32 {
        ((value.clamp(self.min, self.max) - self.min) / (self.max - self.min)) as f32
    }

    fn event(&self, value: f64) -> clap_sys::events::clap_event_param_value {
        audio::event(self.id, value)
    }
}

fn display_string(chars: &[c_char]) -> String {
    let bytes: Vec<_> = chars
        .iter()
        .take_while(|&&ch| ch != 0)
        .map(|&ch| ch as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

struct Control {
    native: Option<Native>,
    params: Vec<Parameter>,
}

impl Control {
    fn native(&self) -> &Native {
        self.native.as_ref().unwrap()
    }
}

impl PluginControl for Control {
    fn value_text(&self, index: usize, value: f32) -> String {
        let native = self.native();
        let value = self.params[index].plain(value);
        // SAFETY: the params ID selects the corresponding extension and formatting
        // is on the plugin main thread with a bounded writable output buffer.
        unsafe {
            if let Some(format) = native
                .extension::<clap_plugin_params>(CLAP_EXT_PARAMS)
                .and_then(|p| p.value_to_text)
            {
                let mut text = [0; 128];
                if format(
                    native.plugin(),
                    self.params[index].id,
                    value,
                    text.as_mut_ptr(),
                    text.len() as u32,
                ) {
                    return display_string(&text);
                }
            }
        }
        format!("{value:.2}")
    }

    fn set_value(&self, _: usize, _: f32) {
        // The engine delivers parameter changes to process() through its atomic values.
    }

    fn save_state(&self) -> Result<Vec<u8>, String> {
        let native = self.native();
        match native.state().and_then(|state| state.save) {
            Some(save) => stream::save(save, native.plugin()),
            None => Ok(Vec::new()),
        }
    }

    fn needs_restart(&self) -> bool {
        self.native().host_data.restart.load(Ordering::Relaxed)
    }

    fn runtime_error(&self) -> Option<&'static str> {
        let native = self.native();
        if native
            .audio
            .upgrade()
            .is_some_and(|audio| audio.failed.load(Ordering::Relaxed))
        {
            Some("CLAP processing failed. Audio passes through when the effect fails.")
        } else if self.needs_restart() {
            Some("CLAP effect requested a restart. Reload the profile to apply the change.")
        } else {
            None
        }
    }

    fn poll(&self) {
        let native = self.native();
        if native.host_data.callback.swap(false, Ordering::AcqRel)
            && let Some(callback) = native.plugin().on_main_thread
        {
            // SAFETY: the plugin requested this callback and the control owns the main thread.
            unsafe { callback(native.plugin()) };
        }
    }
}

impl Drop for Control {
    fn drop(&mut self) {
        let native = self.native.take().unwrap();
        if native.audio.strong_count() > 0 {
            RETIRED.with_borrow_mut(|retired| retired.0.push(native));
        }
    }
}

struct Retired(Vec<Native>);

impl Drop for Retired {
    fn drop(&mut self) {
        // A caller which exits its main thread before stopping audio must not
        // invalidate an outstanding audio lease. The service joins the backend.
        for native in self.0.drain(..) {
            if native.audio.strong_count() > 0 {
                std::mem::forget(native);
            }
        }
    }
}

/// Reclaim instances after their processors have left the engine.
pub fn collect_retired() {
    RETIRED.with_borrow_mut(|retired| retired.0.retain(|native| native.audio.strong_count() > 0));
}
