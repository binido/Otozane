//! Native LADSPA 1.1 audio-effect discovery and real-time hosting.
//!
//! ## Host conventions
//! - **Identity**: plugin UID is the descriptor `UniqueID` as a decimal string;
//!   editable parameter keys are control input port indices as decimal strings.
//! - **Audio layouts**: admits descriptors with 1 or 2 audio inputs and 1 or 2
//!   audio outputs; excludes descriptors without both audio input and output,
//!   and rejects layouts wider than stereo.
//!   - Mono host with stereo plugin duplicates mono input to L/R and averages
//!     stereo outputs `(L + R) * 0.5`.
//!   - Stereo host with mono plugin averages stereo inputs `(L + R) * 0.5` and
//!     duplicates mono output to L/R.
//!   - Input and output scratch buffers are always distinct, honoring
//!     `LADSPA_PROPERTY_INPLACE_BROKEN`.
//! - **State**: LADSPA has no standard opaque state API. Explicit control input
//!   values are persisted in profiles; `save_state` returns `Ok(None)` and
//!   non-empty state blobs are rejected on restore.
//! - **Latency**: LADSPA has no standard declared latency API, but plugins
//!   commonly expose a control output port named `latency` or `_latency`
//!   (including DPF and SWH). When present, initial latency is probed off the
//!   callback and capped at one second (48,000 frames).

mod audio;
mod ffi;
mod module;

use crate::{Instance, PluginControl};
use audio::{LadspaAudio, LadspaLease};
use ffi::{
    LADSPA_HINT_BOUNDED_ABOVE, LADSPA_HINT_BOUNDED_BELOW, LADSPA_HINT_DEFAULT_0,
    LADSPA_HINT_DEFAULT_1, LADSPA_HINT_DEFAULT_100, LADSPA_HINT_DEFAULT_440,
    LADSPA_HINT_DEFAULT_HIGH, LADSPA_HINT_DEFAULT_LOW, LADSPA_HINT_DEFAULT_MASK,
    LADSPA_HINT_DEFAULT_MAXIMUM, LADSPA_HINT_DEFAULT_MIDDLE, LADSPA_HINT_DEFAULT_MINIMUM,
    LADSPA_HINT_INTEGER, LADSPA_HINT_LOGARITHMIC, LADSPA_HINT_SAMPLE_RATE, LADSPA_HINT_TOGGLED,
    LADSPA_PORT_AUDIO, LADSPA_PORT_CONTROL, LADSPA_PORT_INPUT, LADSPA_PORT_OUTPUT,
    LadspaDescriptor, LadspaPortRangeHint,
};
use module::Module;
use otozane_core::config::{PluginFormat, PluginRef};
use otozane_core::param::ParamDesc;
use otozane_core::protocol::PluginInfo;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, OsStr, c_ulong};
use std::path::{Path, PathBuf};

const MAX_LATENCY_FRAMES: usize = 48_000;
const MAX_PORTS: usize = 4096;
const MAX_WALK_DEPTH: u8 = 8;

/// Returns active LADSPA search directories: `LADSPA_PATH` when set and
/// containing at least one absolute path, otherwise `~/.ladspa`,
/// `/usr/local/lib/ladspa`, and `/usr/lib/ladspa`.
pub fn default_dirs() -> Vec<PathBuf> {
    let ladspa_path = std::env::var_os("LADSPA_PATH");
    let home = std::env::home_dir();
    default_dirs_from(ladspa_path.as_deref(), home.as_deref())
}

/// Active LADSPA roots plus absolute non-empty `plugin_dirs` entries.
pub fn search_dirs(extra: &[String]) -> Vec<PathBuf> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for path in default_dirs().into_iter().chain(
        extra
            .iter()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .filter(|p| p.is_absolute()),
    ) {
        if !path.as_os_str().is_empty() && seen.insert(path.clone()) {
            out.push(path);
        }
    }
    out
}

fn default_dirs_from(ladspa_path: Option<&OsStr>, home: Option<&Path>) -> Vec<PathBuf> {
    if let Some(paths) = ladspa_path {
        let mut seen = HashSet::new();
        let custom: Vec<PathBuf> = std::env::split_paths(paths)
            .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
            .filter(|p| seen.insert(p.clone()))
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    let mut seen = HashSet::new();
    let mut dirs = Vec::new();
    for dir in home.map(|h| h.join(".ladspa")).into_iter().chain([
        PathBuf::from("/usr/local/lib/ladspa"),
        PathBuf::from("/usr/lib/ladspa"),
    ]) {
        if dir.is_absolute() && seen.insert(dir.clone()) {
            dirs.push(dir);
        }
    }
    dirs
}

/// Discovers LADSPA shared libraries under `root` up to depth 8.
/// Skips VST3, CLAP, LV2, and AU bundles so shared plugin directories do not
/// expose internal bundle binaries as LADSPA libraries.
pub fn find_libraries(root: &Path) -> Vec<PathBuf> {
    fn is_library_file(path: &Path) -> bool {
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            return false;
        };
        if cfg!(target_os = "macos") {
            ext.eq_ignore_ascii_case("dylib") || ext.eq_ignore_ascii_case("so")
        } else {
            ext.eq_ignore_ascii_case("so")
        }
    }

    fn walk(
        dir: &Path,
        depth: u8,
        seen_dirs: &mut HashSet<PathBuf>,
        seen_files: &mut HashSet<PathBuf>,
        out: &mut Vec<PathBuf>,
    ) {
        if depth == 0 || !dir.canonicalize().is_ok_and(|p| seen_dirs.insert(p)) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(meta) = std::fs::metadata(&path) else {
                continue;
            };
            if meta.is_dir() {
                if path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| {
                        ext.eq_ignore_ascii_case("vst3")
                            || ext.eq_ignore_ascii_case("clap")
                            || ext.eq_ignore_ascii_case("lv2")
                            || ext.eq_ignore_ascii_case("component")
                    })
                {
                    continue;
                }
                walk(&path, depth - 1, seen_dirs, seen_files, out);
            } else if meta.is_file() && is_library_file(&path) {
                let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
                if seen_files.insert(resolved) {
                    out.push(path);
                }
            }
        }
    }

    let mut out = Vec::new();
    if root.is_absolute() {
        walk(
            root,
            MAX_WALK_DEPTH,
            &mut HashSet::new(),
            &mut HashSet::new(),
            &mut out,
        );
    }
    out
}

/// Called in the isolated scanner subprocess (`otozaned --scan-format ladspa <library>`).
pub fn scan(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let locator = path
        .to_str()
        .ok_or("LADSPA plugin path is not valid UTF-8")?
        .to_owned();
    let module = Module::load(path)?;
    let descriptors = module.descriptors()?;

    let mut uid_counts: HashMap<u64, usize> = HashMap::new();
    for &desc_ptr in &descriptors {
        // SAFETY: `desc_ptr` is a static descriptor owned by `module`.
        let desc = unsafe { &*desc_ptr };
        *uid_counts.entry(desc.unique_id).or_insert(0) += 1;
    }

    let mut infos = Vec::new();
    let mut first_error = None;
    let sample_rate = otozane_core::SAMPLE_RATE as f32;

    for desc_ptr in descriptors {
        // SAFETY: `desc_ptr` is a static descriptor owned by `module`.
        let desc = unsafe { &*desc_ptr };
        if uid_counts.get(&desc.unique_id).copied().unwrap_or(0) > 1 {
            first_error.get_or_insert_with(|| {
                format!(
                    "LADSPA library repeats descriptor UniqueID '{}'",
                    desc.unique_id
                )
            });
            continue;
        }
        match parse_descriptor(desc, sample_rate) {
            Ok(DescriptorFilter::Admitted(meta)) => {
                infos.push(PluginInfo {
                    plugin: PluginRef {
                        format: PluginFormat::Ladspa,
                        path: locator.clone(),
                        uid: meta.unique_id.to_string(),
                        name: meta.name,
                        vendor: meta.vendor,
                    },
                    category: "Fx".into(),
                });
            }
            Ok(DescriptorFilter::NotAudioEffect) => {}
            Err(err) => {
                first_error.get_or_insert(err);
            }
        }
    }

    if infos.is_empty()
        && let Some(err) = first_error
    {
        return Err(err);
    }
    Ok(infos)
}

pub(crate) fn instantiate(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    values: &BTreeMap<String, f32>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    if !matches!(channels, 1 | 2)
        || !(1..=otozane_core::engine::MAX_BLOCK).contains(&max_block)
        || !sample_rate.is_finite()
        || sample_rate < 1.0
    {
        return Err("unsupported LADSPA engine block size, sample rate, or channel count".into());
    }
    if let Some(bytes) = state
        && !bytes.is_empty()
    {
        return Err("LADSPA plugins do not support opaque state restoration".into());
    }

    let uid: u64 = plugin
        .uid
        .parse()
        .map_err(|_| format!("invalid LADSPA UniqueID '{}'", plugin.uid))?;
    let module = Module::load(Path::new(&plugin.path))?;
    let desc_ptr = module.find_descriptor(uid)?;
    // SAFETY: `desc_ptr` is a static LADSPA descriptor owned by `module`.
    let desc = unsafe { &*desc_ptr };

    let meta = match parse_descriptor(desc, sample_rate)? {
        DescriptorFilter::Admitted(meta) => meta,
        DescriptorFilter::NotAudioEffect => {
            return Err(format!(
                "LADSPA plugin '{}' is not an audio effect (requires audio input and output ports)",
                plugin.name
            ));
        }
    };

    let instantiate_fn = desc
        .instantiate
        .ok_or("LADSPA descriptor missing instantiate")?;
    let connect_port_fn = desc
        .connect_port
        .ok_or("LADSPA descriptor missing connect_port")?;
    let run_fn = desc.run.ok_or("LADSPA descriptor missing run")?;

    // SAFETY: `desc_ptr` is valid and `sample_rate` is finite and positive.
    let handle = unsafe { instantiate_fn(desc_ptr, sample_rate.round() as c_ulong) };
    if handle.is_null() {
        return Err(format!(
            "LADSPA plugin '{}' failed to instantiate",
            meta.name
        ));
    }

    let lease = LadspaLease {
        handle,
        descriptor: desc_ptr,
        run: run_fn,
        activated: false,
        _module: module,
    };

    let mut input_buffers = [
        vec![0.0f32; max_block].into_boxed_slice(),
        vec![0.0f32; max_block].into_boxed_slice(),
    ];
    let mut output_buffers = [
        vec![0.0f32; max_block].into_boxed_slice(),
        vec![0.0f32; max_block].into_boxed_slice(),
    ];

    let mut control_in_vec = Vec::new();
    let mut control_out_vec = Vec::new();
    let mut param_descs = Vec::new();
    let mut initial_values = Vec::new();
    let mut param_ports = Vec::new();
    let mut port_connections = Vec::with_capacity(meta.ports.len());
    let mut latency_out_slot = None;

    enum PortTarget {
        AudioIn(usize),
        AudioOut(usize),
        ControlIn(usize),
        ControlOut(usize),
    }

    let mut audio_in_idx = 0usize;
    let mut audio_out_idx = 0usize;

    for port in &meta.ports {
        match &port.kind {
            PortKind::AudioInput => {
                port_connections.push((port.index, PortTarget::AudioIn(audio_in_idx)));
                audio_in_idx += 1;
            }
            PortKind::AudioOutput => {
                port_connections.push((port.index, PortTarget::AudioOut(audio_out_idx)));
                audio_out_idx += 1;
            }
            PortKind::ControlInput(mapping) => {
                let slot = control_in_vec.len();
                let key = port.index.to_string();
                let mut norm = mapping.default_norm;
                if let Some(&saved) = values.get(&key)
                    && saved.is_finite()
                {
                    norm = saved.clamp(0.0, 1.0);
                }
                control_in_vec.push(mapping.denormalize(norm));
                let mut param_desc = mapping.to_param_desc(&key);
                param_desc.sanitize();
                param_descs.push(param_desc);
                initial_values.push(norm);
                param_ports.push((slot, mapping.clone()));
                port_connections.push((port.index, PortTarget::ControlIn(slot)));
            }
            PortKind::ControlOutput { reports_latency } => {
                let slot = control_out_vec.len();
                control_out_vec.push(0.0f32);
                if *reports_latency && latency_out_slot.is_none() {
                    latency_out_slot = Some(slot);
                }
                port_connections.push((port.index, PortTarget::ControlOut(slot)));
            }
        }
    }

    let mut control_in = control_in_vec.into_boxed_slice();
    let mut control_out = control_out_vec.into_boxed_slice();

    for (port_index, target) in port_connections {
        let ptr = match target {
            PortTarget::AudioIn(i) => input_buffers[i].as_mut_ptr(),
            PortTarget::AudioOut(i) => output_buffers[i].as_mut_ptr(),
            PortTarget::ControlIn(i) => &raw mut control_in[i],
            PortTarget::ControlOut(i) => &raw mut control_out[i],
        };
        // SAFETY: `ptr` points into heap-allocated slices moved into `LadspaAudio`,
        // where `lease` drops (calling `deactivate`/`cleanup`) before the slices are freed.
        unsafe { connect_port_fn(handle, port_index as c_ulong, ptr) };
    }

    let mappings: Vec<ControlMapping> = param_ports.iter().map(|(_, m)| m.clone()).collect();
    let mut processor = LadspaAudio {
        lease,
        plugin_inputs: meta.audio_inputs,
        plugin_outputs: meta.audio_outputs,
        latency: 0,
        input_buffers,
        output_buffers,
        control_in,
        control_out,
        param_ports,
    };

    processor.activate();

    if let Some(lat_slot) = latency_out_slot {
        processor.probe_latency(lat_slot, max_block, MAX_LATENCY_FRAMES, &meta.name)?;
    }

    Ok(Instance {
        processor: Box::new(processor),
        control: Box::new(LadspaControl { mappings }),
        params: param_descs,
        values: initial_values,
    })
}

struct LadspaControl {
    mappings: Vec<ControlMapping>,
}

impl PluginControl for LadspaControl {
    fn value_text(&self, index: usize, value: f32) -> String {
        self.mappings
            .get(index)
            .map_or_else(String::new, |mapping| mapping.format_value(value))
    }

    fn set_value(&self, _index: usize, _value: f32) {}

    fn save_state(&self) -> Result<Option<Vec<u8>>, String> {
        // LADSPA 1.1 has no opaque state extension; explicit control values are persisted by key.
        Ok(None)
    }

    fn needs_restart(&self) -> bool {
        false
    }
}

enum DescriptorFilter {
    Admitted(DescriptorMeta),
    NotAudioEffect,
}

struct DescriptorMeta {
    unique_id: u64,
    name: String,
    vendor: String,
    audio_inputs: usize,
    audio_outputs: usize,
    ports: Vec<PortMeta>,
}

struct PortMeta {
    index: usize,
    kind: PortKind,
}

enum PortKind {
    AudioInput,
    AudioOutput,
    ControlInput(ControlMapping),
    ControlOutput { reports_latency: bool },
}

fn read_c_string(ptr: *const std::ffi::c_char) -> Option<String> {
    if ptr.is_null() {
        return None;
    }
    // SAFETY: LADSPA descriptor strings are static NUL-terminated C strings owned by the module.
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy();
    let trimmed = s.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn is_latency_port_name(name: &str) -> bool {
    let trimmed = name.trim();
    trimmed.eq_ignore_ascii_case("latency") || trimmed.eq_ignore_ascii_case("_latency")
}

fn parse_descriptor(desc: &LadspaDescriptor, sample_rate: f32) -> Result<DescriptorFilter, String> {
    let unique_id = desc.unique_id;
    let name = read_c_string(desc.name)
        .or_else(|| read_c_string(desc.label))
        .unwrap_or_else(|| format!("LADSPA {unique_id}"));
    let vendor = read_c_string(desc.maker).unwrap_or_default();

    if desc.instantiate.is_none() {
        return Err(format!(
            "LADSPA descriptor '{name}' missing instantiate callback"
        ));
    }
    if desc.connect_port.is_none() {
        return Err(format!(
            "LADSPA descriptor '{name}' missing connect_port callback"
        ));
    }
    if desc.run.is_none() {
        return Err(format!("LADSPA descriptor '{name}' missing run callback"));
    }
    if desc.cleanup.is_none() {
        return Err(format!(
            "LADSPA descriptor '{name}' missing cleanup callback"
        ));
    }

    let port_count = usize::try_from(desc.port_count).unwrap_or(usize::MAX);
    if port_count > MAX_PORTS {
        return Err(format!(
            "LADSPA descriptor '{name}' declares too many ports ({port_count})"
        ));
    }
    if port_count == 0 {
        return Ok(DescriptorFilter::NotAudioEffect);
    }
    if desc.port_descriptors.is_null()
        || desc.port_names.is_null()
        || desc.port_range_hints.is_null()
    {
        return Err(format!("LADSPA descriptor '{name}' has null port metadata"));
    }

    let mut ports = Vec::with_capacity(port_count);
    let mut audio_inputs = 0usize;
    let mut audio_outputs = 0usize;

    for index in 0..port_count {
        // SAFETY: `index < port_count` and all three port arrays are non-null.
        let pd = unsafe { *desc.port_descriptors.add(index) };
        let port_name_ptr = unsafe { *desc.port_names.add(index) };
        let hint = unsafe { *desc.port_range_hints.add(index) };

        let is_input = (pd & LADSPA_PORT_INPUT) != 0;
        let is_output = (pd & LADSPA_PORT_OUTPUT) != 0;
        let is_audio = (pd & LADSPA_PORT_AUDIO) != 0;
        let is_control = (pd & LADSPA_PORT_CONTROL) != 0;

        if is_input == is_output || is_audio == is_control {
            return Err(format!(
                "LADSPA descriptor '{name}' has invalid port descriptor {pd:#x} at port {index}"
            ));
        }

        let port_name = read_c_string(port_name_ptr).unwrap_or_else(|| format!("Port {index}"));

        let kind = match (is_audio, is_input) {
            (true, true) => {
                audio_inputs += 1;
                PortKind::AudioInput
            }
            (true, false) => {
                audio_outputs += 1;
                PortKind::AudioOutput
            }
            (false, true) => {
                let mapping = ControlMapping::from_hint(port_name, hint, sample_rate);
                PortKind::ControlInput(mapping)
            }
            (false, false) => PortKind::ControlOutput {
                reports_latency: is_latency_port_name(&port_name),
            },
        };
        ports.push(PortMeta { index, kind });
    }

    if audio_inputs == 0 || audio_outputs == 0 {
        return Ok(DescriptorFilter::NotAudioEffect);
    }
    if audio_inputs > 2 || audio_outputs > 2 {
        return Err(format!(
            "LADSPA plugin '{name}' has unsupported audio layout ({audio_inputs} in, {audio_outputs} out); expected 1 or 2 channels"
        ));
    }

    Ok(DescriptorFilter::Admitted(DescriptorMeta {
        unique_id,
        name,
        vendor,
        audio_inputs,
        audio_outputs,
        ports,
    }))
}

#[derive(Debug, Clone)]
pub(super) struct ControlMapping {
    name: String,
    min: f32,
    max: f32,
    default_norm: f32,
    toggled: bool,
    integer: bool,
    logarithmic: bool,
}

impl ControlMapping {
    fn from_hint(name: String, hint: LadspaPortRangeHint, sample_rate: f32) -> Self {
        let d = hint.hint_descriptor;
        let default_hint = d & LADSPA_HINT_DEFAULT_MASK;
        let toggled = (d & LADSPA_HINT_TOGGLED) != 0;

        if toggled {
            let default_plain = match default_hint {
                LADSPA_HINT_DEFAULT_1 | LADSPA_HINT_DEFAULT_MAXIMUM => 1.0,
                _ => 0.0,
            };
            let mut mapping = Self {
                name,
                min: 0.0,
                max: 1.0,
                default_norm: 0.0,
                toggled: true,
                integer: false,
                logarithmic: false,
            };
            mapping.default_norm = mapping.normalize(default_plain);
            return mapping;
        }

        let bounded_below = (d & LADSPA_HINT_BOUNDED_BELOW) != 0;
        let bounded_above = (d & LADSPA_HINT_BOUNDED_ABOVE) != 0;
        let sample_rate_scaled = (d & LADSPA_HINT_SAMPLE_RATE) != 0;
        let integer = (d & LADSPA_HINT_INTEGER) != 0;
        let logarithmic_hint = (d & LADSPA_HINT_LOGARITHMIC) != 0;

        let scale = |v: f32| -> Option<f32> {
            if !v.is_finite() {
                return None;
            }
            let scaled = if sample_rate_scaled {
                v * sample_rate
            } else {
                v
            };
            scaled.is_finite().then_some(scaled)
        };

        let lower = bounded_below.then(|| scale(hint.lower_bound)).flatten();
        let upper = bounded_above.then(|| scale(hint.upper_bound)).flatten();

        let const_default = match default_hint {
            LADSPA_HINT_DEFAULT_0 => Some(0.0f32),
            LADSPA_HINT_DEFAULT_1 => Some(1.0f32),
            LADSPA_HINT_DEFAULT_100 => Some(100.0f32),
            LADSPA_HINT_DEFAULT_440 => Some(440.0f32),
            _ => None,
        };

        let (mut min, mut max) = match (lower, upper) {
            (Some(lo), Some(hi)) => {
                if lo <= hi {
                    (lo, hi)
                } else {
                    (hi, lo)
                }
            }
            (Some(lo), None) => {
                let fallback_span = if sample_rate_scaled { sample_rate } else { 1.0 };
                let mut hi = if lo < 0.0 { 0.0 } else { lo + fallback_span };
                if let Some(def) = const_default
                    && def > hi
                {
                    hi = def;
                }
                if !hi.is_finite() || hi < lo {
                    hi = lo;
                }
                (lo, hi)
            }
            (None, Some(hi)) => {
                let fallback_span = if sample_rate_scaled { sample_rate } else { 1.0 };
                let mut lo = if hi > 0.0 { 0.0 } else { hi - fallback_span };
                if let Some(def) = const_default
                    && def < lo
                {
                    lo = def;
                }
                if !lo.is_finite() || lo > hi {
                    lo = hi;
                }
                (lo, hi)
            }
            (None, None) => match const_default {
                Some(def) if def > 0.0 => (0.0, def),
                _ => (0.0, 1.0),
            },
        };

        let (orig_min, orig_max) = (min, max);
        // Per ladspa.h, integer bounds may be slightly padded (e.g. [-0.1, 3.1] for {0,1,2,3}).
        // Keep the original scaled bounds for default interpolation, then round and clamp
        // the resulting default into the tightened integer range.
        if integer {
            let ceil_min = min.ceil();
            let floor_max = max.floor();
            if ceil_min.is_finite() && floor_max.is_finite() && ceil_min <= floor_max {
                min = ceil_min;
                max = floor_max;
            }
        }

        let logarithmic = logarithmic_hint && min > 0.0 && max > min;
        let orig_logarithmic = logarithmic_hint && orig_min > 0.0 && orig_max > orig_min;

        let raw_default = match default_hint {
            LADSPA_HINT_DEFAULT_MINIMUM => orig_min,
            LADSPA_HINT_DEFAULT_MAXIMUM => orig_max,
            LADSPA_HINT_DEFAULT_LOW => {
                if orig_logarithmic {
                    (f64::from(orig_min).ln() * 0.75 + f64::from(orig_max).ln() * 0.25).exp() as f32
                } else {
                    (f64::from(orig_min) * 0.75 + f64::from(orig_max) * 0.25) as f32
                }
            }
            LADSPA_HINT_DEFAULT_MIDDLE => {
                if orig_logarithmic {
                    (f64::from(orig_min).ln() * 0.5 + f64::from(orig_max).ln() * 0.5).exp() as f32
                } else {
                    (f64::from(orig_min) * 0.5 + f64::from(orig_max) * 0.5) as f32
                }
            }
            LADSPA_HINT_DEFAULT_HIGH => {
                if orig_logarithmic {
                    (f64::from(orig_min).ln() * 0.25 + f64::from(orig_max).ln() * 0.75).exp() as f32
                } else {
                    (f64::from(orig_min) * 0.25 + f64::from(orig_max) * 0.75) as f32
                }
            }
            LADSPA_HINT_DEFAULT_0 => 0.0,
            LADSPA_HINT_DEFAULT_1 => 1.0,
            LADSPA_HINT_DEFAULT_100 => 100.0,
            LADSPA_HINT_DEFAULT_440 => 440.0,
            _ => {
                if min <= 0.0 && 0.0 <= max {
                    0.0
                } else {
                    min
                }
            }
        };

        let mut default_plain = if raw_default.is_finite() {
            raw_default
        } else {
            min
        };
        if integer {
            default_plain = default_plain.round();
        }
        default_plain = default_plain.clamp(min, max);

        let mut mapping = Self {
            name,
            min,
            max,
            default_norm: 0.0,
            toggled: false,
            integer,
            logarithmic,
        };
        mapping.default_norm = mapping.normalize(default_plain);
        mapping
    }

    pub(super) fn normalize(&self, plain: f32) -> f32 {
        if !plain.is_finite() {
            return self.default_norm;
        }
        if self.toggled {
            return if plain > 0.0 { 1.0 } else { 0.0 };
        }
        let min = f64::from(self.min);
        let max = f64::from(self.max);
        let clamped = f64::from(plain.clamp(self.min, self.max));
        let span = max - min;
        if span <= 0.0 {
            return 0.0;
        }
        if self.logarithmic {
            let denom = (max / min).ln();
            if denom <= 0.0 || !denom.is_finite() {
                return 0.0;
            }
            let ratio = (clamped / min).ln() / denom;
            return ratio.clamp(0.0, 1.0) as f32;
        }
        ((clamped - min) / span).clamp(0.0, 1.0) as f32
    }

    pub(super) fn denormalize(&self, norm: f32) -> f32 {
        let norm = if norm.is_finite() {
            f64::from(norm.clamp(0.0, 1.0))
        } else {
            f64::from(self.default_norm)
        };
        if self.toggled {
            return if norm >= 0.5 { 1.0 } else { 0.0 };
        }
        let min = f64::from(self.min);
        let max = f64::from(self.max);
        if max <= min {
            return self.min;
        }
        let plain = if self.logarithmic {
            min * (max / min).powf(norm)
        } else {
            min + norm * (max - min)
        };
        let result = if self.integer { plain.round() } else { plain };
        (result as f32).clamp(self.min, self.max)
    }

    fn to_param_desc(&self, key: &str) -> ParamDesc {
        let steps = if self.toggled {
            1
        } else if self.integer {
            let span = (self.max - self.min).round();
            if span >= 1.0 {
                (span as u32).min(10_000)
            } else {
                0
            }
        } else {
            0
        };
        ParamDesc {
            key: key.to_owned(),
            name: self.name.clone(),
            min: 0.0,
            max: 1.0,
            default: self.default_norm,
            unit: String::new(),
            steps,
            log: self.logarithmic,
            choices: Vec::new(),
        }
    }

    fn format_value(&self, norm: f32) -> String {
        if self.toggled {
            return if norm >= 0.5 { "On" } else { "Off" }.into();
        }
        let plain = self.denormalize(norm);
        if self.integer {
            format!("{}", plain.round() as i64)
        } else {
            format!("{plain:.2}")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::{CString, OsString};
    use std::ptr::{null, null_mut};

    #[test]
    fn default_dirs_use_standard_roots_and_ladspa_path_override() {
        let home = Path::new("/Users/tester");
        assert_eq!(
            default_dirs_from(None, Some(home)),
            vec![
                PathBuf::from("/Users/tester/.ladspa"),
                PathBuf::from("/usr/local/lib/ladspa"),
                PathBuf::from("/usr/lib/ladspa"),
            ]
        );

        let override_path = OsString::from("/opt/ladspa::relative/path:/custom/ladspa:/opt/ladspa");
        assert_eq!(
            default_dirs_from(Some(&override_path), Some(home)),
            vec![
                PathBuf::from("/opt/ladspa"),
                PathBuf::from("/custom/ladspa"),
            ]
        );

        // Empty or relative-only LADSPA_PATH falls back to standard roots.
        assert_eq!(
            default_dirs_from(Some(OsStr::new(":relative/only")), Some(home)),
            vec![
                PathBuf::from("/Users/tester/.ladspa"),
                PathBuf::from("/usr/local/lib/ladspa"),
                PathBuf::from("/usr/lib/ladspa"),
            ]
        );
    }

    #[test]
    fn find_libraries_skips_native_bundles_handles_cycles_and_deduplicates() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        let ext = if cfg!(target_os = "macos") {
            "dylib"
        } else {
            "so"
        };
        let top_lib = root.join(format!("amp.{ext}"));
        std::fs::write(&top_lib, b"").unwrap();
        let nested = root.join("sub");
        std::fs::create_dir_all(&nested).unwrap();
        let nested_so = nested.join("filter.so");
        std::fs::write(&nested_so, b"").unwrap();

        // Symlink alias to top_lib and directory cycle back to root.
        std::os::unix::fs::symlink(&top_lib, nested.join(format!("amp_alias.{ext}"))).unwrap();
        std::os::unix::fs::symlink(root, nested.join("loop")).unwrap();

        // Libraries inside other plugin format bundles must be ignored.
        let vst3 = root.join("Other.vst3/Contents/x86_64-linux");
        let lv2 = root.join("Other.lv2");
        let clap = root.join("Other.clap/Contents/MacOS");
        std::fs::create_dir_all(&vst3).unwrap();
        std::fs::create_dir_all(&lv2).unwrap();
        std::fs::create_dir_all(&clap).unwrap();
        std::fs::write(vst3.join("other.so"), b"").unwrap();
        std::fs::write(lv2.join(format!("other.{ext}")), b"").unwrap();
        std::fs::write(clap.join("other.dylib"), b"").unwrap();

        let found = find_libraries(root);
        assert_eq!(found, vec![top_lib, nested_so]);
    }

    #[test]
    fn control_mapping_handles_bounds_log_integer_sample_rate_and_toggles() {
        // Bounded linear with middle default.
        let linear = ControlMapping::from_hint(
            "Gain".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_DEFAULT_MIDDLE,
                lower_bound: -12.0,
                upper_bound: 12.0,
            },
            48_000.0,
        );
        assert!((linear.denormalize(linear.default_norm) - 0.0).abs() < 1e-5);
        assert!((linear.default_norm - 0.5).abs() < 1e-5);
        assert!((linear.denormalize(0.75) - 6.0).abs() < 1e-5);
        assert_eq!(linear.format_value(0.5), "0.00");

        // Logarithmic frequency with sample-rate scaling and low/middle/high defaults.
        let log_freq = ControlMapping::from_hint(
            "Cutoff".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_SAMPLE_RATE
                    | LADSPA_HINT_LOGARITHMIC
                    | LADSPA_HINT_DEFAULT_MIDDLE,
                lower_bound: 0.001, // 48 Hz at 48 kHz
                upper_bound: 0.5,   // 24,000 Hz at 48 kHz
            },
            48_000.0,
        );
        assert!(log_freq.logarithmic);
        assert!((log_freq.min - 48.0).abs() < 1e-3);
        assert!((log_freq.max - 24_000.0).abs() < 1e-3);
        let expected_mid = (48.0f64 * 24_000.0f64).sqrt() as f32;
        assert!((log_freq.denormalize(log_freq.default_norm) - expected_mid).abs() < 1.0);
        assert!((log_freq.default_norm - 0.5).abs() < 1e-4);

        // Padded integer range [-0.1, 3.1] -> integers {0, 1, 2, 3}.
        let int_ctrl = ControlMapping::from_hint(
            "Mode".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_INTEGER
                    | LADSPA_HINT_DEFAULT_1,
                lower_bound: -0.1,
                upper_bound: 3.1,
            },
            48_000.0,
        );
        assert_eq!(int_ctrl.min, 0.0);
        assert_eq!(int_ctrl.max, 3.0);
        assert_eq!(int_ctrl.denormalize(int_ctrl.default_norm), 1.0);
        assert_eq!(int_ctrl.denormalize(0.6), 2.0);
        assert_eq!(int_ctrl.to_param_desc("2").steps, 3);
        assert_eq!(int_ctrl.format_value(1.0), "3");

        // Toggled control with DEFAULT_1.
        let toggle = ControlMapping::from_hint(
            "Invert".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_TOGGLED | LADSPA_HINT_DEFAULT_1,
                lower_bound: f32::NAN,
                upper_bound: f32::INFINITY,
            },
            48_000.0,
        );
        assert_eq!(toggle.default_norm, 1.0);
        assert_eq!(toggle.denormalize(0.0), 0.0);
        assert_eq!(toggle.denormalize(1.0), 1.0);
        assert_eq!(toggle.format_value(0.0), "Off");
        assert_eq!(toggle.format_value(1.0), "On");

        // Non-finite bounds and inverted bounds sanitize to finite ranges.
        let bad = ControlMapping::from_hint(
            "Broken".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_LOGARITHMIC
                    | LADSPA_HINT_DEFAULT_440,
                lower_bound: f32::NAN,
                upper_bound: f32::INFINITY,
            },
            48_000.0,
        );
        assert!(bad.min.is_finite() && bad.max.is_finite() && bad.default_norm.is_finite());
        assert!(!bad.logarithmic);
        assert_eq!(bad.denormalize(bad.default_norm), 440.0);
        assert_eq!(bad.denormalize(f32::NAN), 440.0);
    }

    #[test]
    fn integer_defaults_interpolate_original_bounds_and_clamp_to_integer_endpoints() {
        // [-0.1, 2.1] with DEFAULT_LOW: -0.1 * 0.75 + 2.1 * 0.25 = 0.45 -> rounds to 0, not 1.
        let low = ControlMapping::from_hint(
            "Step".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_INTEGER
                    | LADSPA_HINT_DEFAULT_LOW,
                lower_bound: -0.1,
                upper_bound: 2.1,
            },
            48_000.0,
        );
        assert_eq!(low.min, 0.0);
        assert_eq!(low.max, 2.0);
        assert_eq!(low.denormalize(low.default_norm), 0.0);
        assert_eq!(low.default_norm, 0.0);

        // [0.4, 3.6] tightens to integer endpoints [1, 3]; MINIMUM (0.4 -> round 0) clamps to 1,
        // and MAXIMUM (3.6 -> round 4) clamps to 3.
        let clamped_min = ControlMapping::from_hint(
            "MinClamp".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_INTEGER
                    | LADSPA_HINT_DEFAULT_MINIMUM,
                lower_bound: 0.4,
                upper_bound: 3.6,
            },
            48_000.0,
        );
        assert_eq!(clamped_min.min, 1.0);
        assert_eq!(clamped_min.max, 3.0);
        assert_eq!(clamped_min.denormalize(clamped_min.default_norm), 1.0);

        let clamped_max = ControlMapping::from_hint(
            "MaxClamp".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_INTEGER
                    | LADSPA_HINT_DEFAULT_MAXIMUM,
                lower_bound: 0.4,
                upper_bound: 3.6,
            },
            48_000.0,
        );
        assert_eq!(clamped_max.denormalize(clamped_max.default_norm), 3.0);
        assert_eq!(clamped_max.default_norm, 1.0);
    }

    #[test]
    fn small_positive_ranges_below_f32_epsilon_preserve_normalization() {
        let small = ControlMapping::from_hint(
            "Fine".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_DEFAULT_MAXIMUM,
                lower_bound: 0.0,
                upper_bound: 1e-8,
            },
            48_000.0,
        );
        assert_eq!(small.default_norm, 1.0);
        assert!((small.denormalize(small.default_norm) - 1e-8).abs() < 1e-14);
        assert!((small.normalize(1e-8) - 1.0).abs() < 1e-6);
        assert!((small.normalize(5e-9) - 0.5).abs() < 1e-6);
        assert!((small.denormalize(0.5) - 5e-9).abs() < 1e-14);

        // Zero-width constant range still normalizes cleanly to 0.0 without NaN.
        let constant = ControlMapping::from_hint(
            "Const".into(),
            LadspaPortRangeHint {
                hint_descriptor: LADSPA_HINT_BOUNDED_BELOW
                    | LADSPA_HINT_BOUNDED_ABOVE
                    | LADSPA_HINT_DEFAULT_MAXIMUM,
                lower_bound: 5.0,
                upper_bound: 5.0,
            },
            48_000.0,
        );
        assert_eq!(constant.default_norm, 0.0);
        assert_eq!(constant.denormalize(0.5), 5.0);
    }

    unsafe extern "C" fn dummy_inst(_: *const LadspaDescriptor, _: c_ulong) -> ffi::LadspaHandle {
        null_mut()
    }
    unsafe extern "C" fn dummy_connect(_: ffi::LadspaHandle, _: c_ulong, _: *mut f32) {}
    unsafe extern "C" fn dummy_run(_: ffi::LadspaHandle, _: c_ulong) {}
    unsafe extern "C" fn dummy_cleanup(_: ffi::LadspaHandle) {}

    fn mock_descriptor(
        name: &CString,
        ports: &[ffi::LadspaPortDescriptor],
        port_names: &[*const std::ffi::c_char],
        hints: &[LadspaPortRangeHint],
    ) -> LadspaDescriptor {
        LadspaDescriptor {
            unique_id: 42,
            label: name.as_ptr(),
            properties: 0,
            name: name.as_ptr(),
            maker: name.as_ptr(),
            copyright: null(),
            port_count: ports.len() as c_ulong,
            port_descriptors: ports.as_ptr(),
            port_names: port_names.as_ptr(),
            port_range_hints: hints.as_ptr(),
            implementation_data: null_mut(),
            instantiate: Some(dummy_inst),
            connect_port: Some(dummy_connect),
            activate: None,
            run: Some(dummy_run),
            run_adding: None,
            set_run_adding_gain: None,
            deactivate: None,
            cleanup: Some(dummy_cleanup),
        }
    }

    #[test]
    fn descriptor_filter_excludes_generators_and_rejects_surround_layouts() {
        let name = CString::new("Test").unwrap();
        let p_in = CString::new("in").unwrap();
        let p_out = CString::new("out").unwrap();
        let hint = LadspaPortRangeHint {
            hint_descriptor: 0,
            lower_bound: 0.0,
            upper_bound: 1.0,
        };

        // 0 audio inputs, 1 audio output (oscillator/generator) -> NotAudioEffect.
        let gen_ports = [LADSPA_PORT_AUDIO | LADSPA_PORT_OUTPUT];
        let gen_names = [p_out.as_ptr()];
        let gen_hints = [hint];
        let generator = mock_descriptor(&name, &gen_ports, &gen_names, &gen_hints);
        assert!(matches!(
            parse_descriptor(&generator, 48_000.0).unwrap(),
            DescriptorFilter::NotAudioEffect
        ));

        // 3 audio inputs, 3 audio outputs -> unsupported layout error.
        let sur_ports = [
            LADSPA_PORT_AUDIO | LADSPA_PORT_INPUT,
            LADSPA_PORT_AUDIO | LADSPA_PORT_INPUT,
            LADSPA_PORT_AUDIO | LADSPA_PORT_INPUT,
            LADSPA_PORT_AUDIO | LADSPA_PORT_OUTPUT,
            LADSPA_PORT_AUDIO | LADSPA_PORT_OUTPUT,
            LADSPA_PORT_AUDIO | LADSPA_PORT_OUTPUT,
        ];
        let sur_names = [
            p_in.as_ptr(),
            p_in.as_ptr(),
            p_in.as_ptr(),
            p_out.as_ptr(),
            p_out.as_ptr(),
            p_out.as_ptr(),
        ];
        let sur_hints = [hint; 6];
        let sur = mock_descriptor(&name, &sur_ports, &sur_names, &sur_hints);
        assert!(
            parse_descriptor(&sur, 48_000.0)
                .err()
                .unwrap()
                .contains("unsupported audio layout")
        );

        // Invalid port descriptor (both input and output) -> error.
        let bad_ports = [LADSPA_PORT_AUDIO | LADSPA_PORT_INPUT | LADSPA_PORT_OUTPUT];
        let bad = mock_descriptor(&name, &bad_ports, &gen_names, &gen_hints);
        assert!(
            parse_descriptor(&bad, 48_000.0)
                .err()
                .unwrap()
                .contains("invalid port descriptor")
        );
    }
}
