//! Native LV2 audio-effect discovery and real-time hosting.

mod audio;
mod ffi;
pub mod metadata;
mod module;
pub mod turtle;

use crate::{Instance, PluginControl};
use audio::{Lv2Audio, Lv2Lease};
use ffi::{
    LV2_OPTIONS_INSTANCE, LV2_STATE_ERR_BAD_FLAGS, LV2_STATE_ERR_NO_PROPERTY, LV2_STATE_IS_POD,
    LV2_STATE_IS_PORTABLE, LV2_STATE_SUCCESS, Lv2Descriptor, Lv2Feature, Lv2OptionsOption,
    Lv2StateHandle, Lv2StateInterface, Lv2StateStatus, Lv2Urid, Lv2UridMap, Lv2UridMapHandle,
    Lv2UridUnmap, Lv2UridUnmapHandle,
};
use metadata::{
    BUF_SIZE_BOUNDED, ControlPortMeta, LV2_HARD_RT_CAPABLE, LV2_IN_PLACE_BROKEN, LV2_IS_LIVE,
    OPTIONS_OPTIONS_URI, PortKind, STATE_INTERFACE_URI, URID_MAP_URI, URID_UNMAP_URI,
};
use module::Module;
use otozane_core::config::{PluginFormat, PluginRef};
use otozane_core::param::ParamDesc;
use otozane_core::protocol::PluginInfo;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::{CStr, CString, c_char, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex};

const MAX_LATENCY_FRAMES: usize = 48_000;
const MAX_STATE_ENTRIES: usize = 4096;
const STATE_MAGIC: &[u8; 8] = b"OTZLV2S1";
const ATOM_INT_URI: &str = "http://lv2plug.in/ns/ext/atom#Int";
const ATOM_FLOAT_URI: &str = "http://lv2plug.in/ns/ext/atom#Float";
const BUF_MIN_BLOCK_URI: &str = "http://lv2plug.in/ns/ext/buf-size#minBlockLength";
const BUF_MAX_BLOCK_URI: &str = "http://lv2plug.in/ns/ext/buf-size#maxBlockLength";
const BUF_NOMINAL_BLOCK_URI: &str = "http://lv2plug.in/ns/ext/buf-size#nominalBlockLength";
const PARAM_SAMPLE_RATE_URI: &str = "http://lv2plug.in/ns/ext/parameters#sampleRate";

/// Returns active LV2 search directories: absolute entries from `LV2_PATH` when
/// at least one is present, otherwise the platform's standard LV2 roots.
pub fn default_dirs() -> Vec<PathBuf> {
    if let Some(paths) = std::env::var_os("LV2_PATH") {
        let custom: Vec<PathBuf> = std::env::split_paths(&paths)
            .filter(|p| !p.as_os_str().is_empty() && p.is_absolute())
            .collect();
        if !custom.is_empty() {
            return custom;
        }
    }
    let mut dirs = Vec::new();
    if cfg!(target_os = "macos") {
        dirs.extend(std::env::home_dir().map(|h| h.join("Library/Audio/Plug-Ins/LV2")));
        dirs.push("/Library/Audio/Plug-Ins/LV2".into());
        dirs.extend(std::env::home_dir().map(|h| h.join(".lv2")));
        dirs.push("/usr/local/lib/lv2".into());
        dirs.push("/usr/lib/lv2".into());
    } else {
        dirs.extend(std::env::home_dir().map(|h| h.join(".lv2")));
        dirs.push("/usr/local/lib/lv2".into());
        dirs.push("/usr/lib/lv2".into());
    }
    dirs
}

/// Discovers `.lv2` bundle directories under `root` up to depth 8.
pub fn find_bundles(root: &Path) -> Vec<PathBuf> {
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
                Some("lv2") if path.is_dir() => bundles.push(path),
                Some("vst3" | "clap" | "component" | "lv2") => {}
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

/// Called in the isolated scanner subprocess (`otozaned --scan-format lv2 <bundle>`).
pub fn scan(path: &Path) -> Result<Vec<PluginInfo>, String> {
    let locator = path
        .to_str()
        .ok_or("LV2 bundle path is not valid UTF-8")?
        .to_owned();
    let plugins_meta = metadata::load_bundle(path)?;
    let mut infos = Vec::new();
    let mut first_error = None;
    for meta in plugins_meta {
        let check = Module::load(&meta.binary).and_then(|module| module.find_descriptor(&meta.uri));
        match check {
            Ok(_) => infos.push(PluginInfo {
                plugin: PluginRef {
                    format: PluginFormat::Lv2,
                    path: locator.clone(),
                    uid: meta.uri,
                    name: meta.name,
                    vendor: meta.vendor,
                },
                category: "Fx".into(),
            }),
            Err(err) => {
                first_error.get_or_insert_with(|| format!("{}: {err}", meta.name));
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
    if !matches!(channels, 1 | 2) || !(1..=otozane_core::engine::MAX_BLOCK).contains(&max_block) {
        return Err("unsupported LV2 engine block size or channel count".into());
    }
    let bundle_path = Path::new(&plugin.path);
    let metas = metadata::load_bundle(bundle_path)?;
    let meta = metas
        .into_iter()
        .find(|m| m.uri == plugin.uid)
        .ok_or_else(|| format!("LV2 plugin '{}' not found in {}", plugin.uid, plugin.path))?;

    let module = Module::load(&meta.binary)?;
    let desc_ptr = module.find_descriptor(&meta.uri)?;
    // SAFETY: `desc_ptr` is a static LV2 descriptor owned by `module`.
    let desc = unsafe { &*desc_ptr };
    let instantiate_fn = desc
        .instantiate
        .ok_or("LV2 descriptor missing instantiate")?;
    let connect_port_fn = desc
        .connect_port
        .ok_or("LV2 descriptor missing connect_port")?;
    let run_fn = desc.run.ok_or("LV2 descriptor missing run")?;

    let urid_host = Arc::new(UridHost::new());
    let mut urid_map_c = Box::new(Lv2UridMap {
        handle: Arc::as_ptr(&urid_host).cast_mut().cast(),
        map: urid_map_cb,
    });
    let mut urid_unmap_c = Box::new(Lv2UridUnmap {
        handle: Arc::as_ptr(&urid_host).cast_mut().cast(),
        unmap: urid_unmap_cb,
    });

    let min_block_val: i32 = 1;
    let max_block_val: i32 = max_block as i32;
    let sr_val: f32 = sample_rate;
    let int_urid = urid_host.map(ATOM_INT_URI);
    let float_urid = urid_host.map(ATOM_FLOAT_URI);
    let options = [
        Lv2OptionsOption {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: urid_host.map(BUF_MIN_BLOCK_URI),
            size: std::mem::size_of::<i32>() as u32,
            type_: int_urid,
            value: (&raw const min_block_val).cast(),
        },
        Lv2OptionsOption {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: urid_host.map(BUF_MAX_BLOCK_URI),
            size: std::mem::size_of::<i32>() as u32,
            type_: int_urid,
            value: (&raw const max_block_val).cast(),
        },
        Lv2OptionsOption {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: urid_host.map(BUF_NOMINAL_BLOCK_URI),
            size: std::mem::size_of::<i32>() as u32,
            type_: int_urid,
            value: (&raw const max_block_val).cast(),
        },
        Lv2OptionsOption {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: urid_host.map(PARAM_SAMPLE_RATE_URI),
            size: std::mem::size_of::<f32>() as u32,
            type_: float_urid,
            value: (&raw const sr_val).cast(),
        },
        Lv2OptionsOption {
            context: LV2_OPTIONS_INSTANCE,
            subject: 0,
            key: 0,
            size: 0,
            type_: 0,
            value: null(),
        },
    ];

    let feat_urid_map_uri = CString::new(URID_MAP_URI).unwrap();
    let feat_urid_unmap_uri = CString::new(URID_UNMAP_URI).unwrap();
    let feat_bounded_uri = CString::new(BUF_SIZE_BOUNDED).unwrap();
    let feat_rt_uri = CString::new(LV2_HARD_RT_CAPABLE).unwrap();
    let feat_live_uri = CString::new(LV2_IS_LIVE).unwrap();
    let feat_in_place_uri = CString::new(LV2_IN_PLACE_BROKEN).unwrap();
    let feat_options_uri = CString::new(OPTIONS_OPTIONS_URI).unwrap();

    let f_map = Lv2Feature {
        uri: feat_urid_map_uri.as_ptr(),
        data: (&raw mut *urid_map_c).cast(),
    };
    let f_unmap = Lv2Feature {
        uri: feat_urid_unmap_uri.as_ptr(),
        data: (&raw mut *urid_unmap_c).cast(),
    };
    let f_bounded = Lv2Feature {
        uri: feat_bounded_uri.as_ptr(),
        data: null_mut(),
    };
    let f_rt = Lv2Feature {
        uri: feat_rt_uri.as_ptr(),
        data: null_mut(),
    };
    let f_live = Lv2Feature {
        uri: feat_live_uri.as_ptr(),
        data: null_mut(),
    };
    let f_in_place = Lv2Feature {
        uri: feat_in_place_uri.as_ptr(),
        data: null_mut(),
    };
    let f_options = Lv2Feature {
        uri: feat_options_uri.as_ptr(),
        data: options.as_ptr().cast_mut().cast(),
    };
    let feature_ptrs: [*const Lv2Feature; 8] = [
        &raw const f_map,
        &raw const f_unmap,
        &raw const f_bounded,
        &raw const f_rt,
        &raw const f_live,
        &raw const f_in_place,
        &raw const f_options,
        null(),
    ];

    let mut bundle_bytes = bundle_path.as_os_str().as_bytes().to_vec();
    if !bundle_bytes.ends_with(b"/") {
        bundle_bytes.push(b'/');
    }
    let bundle_c = CString::new(bundle_bytes).map_err(|e| e.to_string())?;

    // SAFETY: `desc_ptr` and `feature_ptrs` are valid for the synchronous `instantiate` call,
    // and `urid_host` outlives the handle via `Lv2Lease`.
    let handle = unsafe {
        instantiate_fn(
            desc_ptr,
            f64::from(sample_rate),
            bundle_c.as_ptr(),
            feature_ptrs.as_ptr(),
        )
    };
    if handle.is_null() {
        return Err(format!("LV2 plugin '{}' failed to instantiate", meta.name));
    }

    let mut lease = Lv2Lease {
        handle,
        descriptor: desc_ptr,
        run: run_fn,
        activated: false,
        _urid_map: urid_map_c,
        _urid_unmap: urid_unmap_c,
        _urid_host: urid_host.clone(),
        _module: module,
    };

    let state_iface = query_state_interface(desc, meta.has_state_interface);

    // Restore opaque LV2 state before applying explicit parameter overrides.
    if let Some(bytes) = state
        && !bytes.is_empty()
    {
        let entries = decode_state_blob(bytes)?;
        let Some(iface) = state_iface else {
            return Err("LV2 plugin does not support state restoration".into());
        };
        let restore_fn = iface
            .restore
            .ok_or("LV2 state interface missing restore function")?;
        let mut restore_ctx = RestoreContext {
            host: &urid_host,
            entries: entries
                .into_iter()
                .map(|e| {
                    (
                        urid_host.map(&e.key_uri),
                        urid_host.map(&e.type_uri),
                        e.flags,
                        e.value,
                    )
                })
                .collect(),
        };
        // SAFETY: `handle` is valid and `restore_ctx` lives for this synchronous call.
        let status = unsafe {
            restore_fn(
                handle,
                state_retrieve_cb,
                (&raw mut restore_ctx).cast(),
                0,
                feature_ptrs.as_ptr(),
            )
        };
        if status != LV2_STATE_SUCCESS {
            return Err(format!("LV2 state restore failed (status {status})"));
        }
    }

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
        Null,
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
            PortKind::ControlInput(ctrl) => {
                let ctrl = ctrl.scaled(sample_rate);
                let slot = control_in_vec.len();
                let mapping = ControlMapping::from_meta(&ctrl);
                let mut norm = mapping.normalize(ctrl.default);
                if ctrl.bypass {
                    control_in_vec.push(1.0f32.clamp(ctrl.min, ctrl.max));
                } else {
                    if let Some(&saved) = values.get(&port.symbol)
                        && saved.is_finite()
                    {
                        norm = saved.clamp(0.0, 1.0);
                    }
                    control_in_vec.push(mapping.denormalize(norm));
                    if !ctrl.hidden {
                        let mut desc = mapping.to_param_desc(&port.symbol, norm);
                        desc.sanitize();
                        param_descs.push(desc);
                        initial_values.push(norm);
                        param_ports.push((slot, mapping));
                    }
                }
                port_connections.push((port.index, PortTarget::ControlIn(slot)));
            }
            PortKind::ControlOutput { reports_latency } => {
                let slot = control_out_vec.len();
                control_out_vec.push(0.0f32);
                if *reports_latency {
                    latency_out_slot = Some(slot);
                }
                port_connections.push((port.index, PortTarget::ControlOut(slot)));
            }
            PortKind::OptionalNull => {
                port_connections.push((port.index, PortTarget::Null));
            }
        }
    }

    let mut control_in = control_in_vec.into_boxed_slice();
    let mut control_out = control_out_vec.into_boxed_slice();

    for (port_index, target) in port_connections {
        let ptr: *mut c_void = match target {
            PortTarget::AudioIn(i) => input_buffers[i].as_mut_ptr().cast(),
            PortTarget::AudioOut(i) => output_buffers[i].as_mut_ptr().cast(),
            PortTarget::ControlIn(i) => (&raw mut control_in[i]).cast(),
            PortTarget::ControlOut(i) => (&raw mut control_out[i]).cast(),
            PortTarget::Null => null_mut(),
        };
        // SAFETY: `ptr` points to heap-allocated slices owned by `Lv2Audio` until after `cleanup`.
        unsafe { connect_port_fn(handle, port_index as u32, ptr) };
    }

    if let Some(activate) = desc.activate {
        // SAFETY: all ports are connected before `activate`.
        unsafe { activate(handle) };
        lease.activated = true;
    }

    let mut latency = 0usize;
    if let Some(lat_slot) = latency_out_slot {
        let mut reported = control_out[lat_slot];
        if (!reported.is_finite() || reported <= 0.0) && max_block >= 1 {
            // Some LV2 plugins only write `reportsLatency` inside `run()`.
            // SAFETY: preallocated silent buffers are connected; priming runs off the callback.
            unsafe { run_fn(handle, 1) };
            reported = control_out[lat_slot];
            if lease.activated {
                if let Some(deactivate) = desc.deactivate {
                    // SAFETY: reset plugin DSP state after priming latency.
                    unsafe { deactivate(handle) };
                }
                if let Some(activate) = desc.activate {
                    // SAFETY: re-activate cleanly before audio routing begins.
                    unsafe { activate(handle) };
                }
            }
        }
        if reported.is_finite() && reported > 0.0 {
            latency = reported.round() as usize;
            if latency > MAX_LATENCY_FRAMES {
                // Drop `lease` (runs deactivate/cleanup) before connected port buffers are freed.
                drop(lease);
                return Err(format!(
                    "LV2 plugin '{}' reports {latency} frames of latency, exceeding the {MAX_LATENCY_FRAMES}-frame limit",
                    meta.name
                ));
            }
        }
    }

    let lease = Arc::new(lease);
    let mappings: Vec<ControlMapping> = param_ports.iter().map(|(_, m)| m.clone()).collect();
    let control = Lv2Control {
        lease: lease.clone(),
        urid_host,
        state_iface,
        mappings,
        values: RefCell::new(initial_values.clone()),
    };
    let processor = Lv2Audio {
        lease,
        plugin_inputs: meta.audio_inputs,
        plugin_outputs: meta.audio_outputs,
        latency,
        input_buffers,
        output_buffers,
        _control_in: control_in,
        _control_out: control_out,
        param_ports,
    };

    Ok(Instance {
        processor: Box::new(processor),
        control: Box::new(control),
        params: param_descs,
        values: initial_values,
    })
}

fn query_state_interface(
    desc: &Lv2Descriptor,
    declared_in_ttl: bool,
) -> Option<&'static Lv2StateInterface> {
    let ext_fn = desc.extension_data?;
    let uri = CString::new(STATE_INTERFACE_URI).ok()?;
    // SAFETY: `extension_data` returns a static extension struct pointer or null.
    let ptr = unsafe { ext_fn(uri.as_ptr()) }.cast::<Lv2StateInterface>();
    if ptr.is_null() {
        let _ = declared_in_ttl;
        return None;
    }
    // SAFETY: LV2 `extension_data` structs have static lifetime in the plugin binary.
    unsafe { ptr.as_ref() }
}

struct Lv2Control {
    lease: Arc<Lv2Lease>,
    urid_host: Arc<UridHost>,
    state_iface: Option<&'static Lv2StateInterface>,
    mappings: Vec<ControlMapping>,
    values: RefCell<Vec<f32>>,
}

impl PluginControl for Lv2Control {
    fn value_text(&self, index: usize, value: f32) -> String {
        let Some(mapping) = self.mappings.get(index) else {
            return String::new();
        };
        mapping.format_value(value)
    }

    fn set_value(&self, index: usize, value: f32) {
        if let Some(slot) = self.values.borrow_mut().get_mut(index) {
            *slot = value.clamp(0.0, 1.0);
        }
    }

    fn save_state(&self) -> Result<Option<Vec<u8>>, String> {
        let Some(iface) = self.state_iface else {
            return Ok(None);
        };
        let Some(save_fn) = iface.save else {
            return Ok(None);
        };
        let mut ctx = SaveContext {
            host: &self.urid_host,
            entries: Vec::new(),
        };
        let empty_features: [*const Lv2Feature; 1] = [null()];
        // SAFETY: `self.lease.handle` is valid and `ctx` lives for this synchronous call.
        let status = unsafe {
            save_fn(
                self.lease.handle,
                state_store_cb,
                (&raw mut ctx).cast(),
                LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
                empty_features.as_ptr(),
            )
        };
        if status != LV2_STATE_SUCCESS {
            return Err(format!("LV2 state save failed (status {status})"));
        }
        if ctx.entries.len() > MAX_STATE_ENTRIES {
            return Err(format!(
                "LV2 state entry count ({}) exceeds {MAX_STATE_ENTRIES}-entry limit",
                ctx.entries.len()
            ));
        }
        Ok(Some(encode_state_blob(&ctx.entries)))
    }

    fn needs_restart(&self) -> bool {
        false
    }
}

#[derive(Clone)]
struct ControlMapping {
    name: String,
    min: f32,
    max: f32,
    unit: String,
    toggled: bool,
    integer: bool,
    logarithmic: bool,
    enumeration: bool,
    scale_points: Vec<(String, f32)>,
}

impl ControlMapping {
    fn from_meta(meta: &ControlPortMeta) -> Self {
        Self {
            name: meta.name.clone(),
            min: meta.min,
            max: meta.max,
            unit: meta.unit.clone(),
            toggled: meta.toggled,
            integer: meta.integer,
            logarithmic: meta.logarithmic && meta.min > 0.0 && meta.max > meta.min,
            enumeration: meta.enumeration && !meta.scale_points.is_empty(),
            scale_points: meta.scale_points.clone(),
        }
    }

    fn normalize(&self, plain: f32) -> f32 {
        let min = f64::from(self.min);
        let max = f64::from(self.max);
        let clamped = f64::from(plain.clamp(self.min, self.max));
        let span = max - min;
        if self.toggled {
            return if clamped >= min + span * 0.5 {
                1.0
            } else {
                0.0
            };
        }
        if self.enumeration {
            let mut best_idx = 0usize;
            let mut best_dist = f64::INFINITY;
            for (idx, (_, val)) in self.scale_points.iter().enumerate() {
                let d = (clamped - f64::from(*val)).abs();
                if d < best_dist {
                    best_dist = d;
                    best_idx = idx;
                }
            }
            let denom = self.scale_points.len().saturating_sub(1).max(1) as f64;
            return (best_idx as f64 / denom).clamp(0.0, 1.0) as f32;
        }
        if span <= f64::from(f32::EPSILON) {
            return 0.0;
        }
        if self.logarithmic {
            let ratio = (clamped / min).ln() / (max / min).ln();
            return ratio.clamp(0.0, 1.0) as f32;
        }
        ((clamped - min) / span).clamp(0.0, 1.0) as f32
    }

    fn denormalize(&self, norm: f32) -> f32 {
        let norm = f64::from(if norm.is_finite() {
            norm.clamp(0.0, 1.0)
        } else {
            0.0
        });
        if self.toggled {
            return if norm >= 0.5 { self.max } else { self.min };
        }
        if self.enumeration {
            let max_idx = self.scale_points.len().saturating_sub(1);
            let idx = ((norm * max_idx as f64).round() as usize).min(max_idx);
            return self.scale_points[idx].1.clamp(self.min, self.max);
        }
        let min = f64::from(self.min);
        let max = f64::from(self.max);
        let plain = if self.logarithmic {
            min * (max / min).powf(norm)
        } else {
            min + norm * (max - min)
        };
        let result = if self.integer { plain.round() } else { plain };
        (result as f32).clamp(self.min, self.max)
    }

    fn to_param_desc(&self, symbol: &str, default_norm: f32) -> ParamDesc {
        let (steps, choices) = if self.toggled {
            (1, Vec::new())
        } else if self.enumeration {
            (
                self.scale_points.len().saturating_sub(1) as u32,
                self.scale_points.iter().map(|(l, _)| l.clone()).collect(),
            )
        } else if self.integer {
            (
                ((self.max - self.min).round().max(1.0) as u32).min(10_000),
                Vec::new(),
            )
        } else {
            (0, Vec::new())
        };
        ParamDesc {
            key: symbol.to_owned(),
            name: self.name.clone(),
            min: 0.0,
            max: 1.0,
            default: default_norm,
            unit: self.unit.clone(),
            steps,
            log: self.logarithmic,
            choices,
        }
    }

    fn format_value(&self, norm: f32) -> String {
        if self.toggled {
            return if norm >= 0.5 { "On" } else { "Off" }.into();
        }
        if self.enumeration {
            let max_idx = self.scale_points.len().saturating_sub(1);
            let idx = ((norm.clamp(0.0, 1.0) * max_idx as f32).round() as usize).min(max_idx);
            return self.scale_points[idx].0.clone();
        }
        let plain = self.denormalize(norm);
        if self.integer {
            format!("{}", plain.round() as i32)
        } else {
            format!("{plain:.2}")
        }
    }
}

pub(super) struct UridHost {
    inner: Mutex<UridTable>,
}

struct UridTable {
    by_uri: HashMap<String, Lv2Urid>,
    entries: Vec<CString>,
}

impl UridHost {
    fn new() -> Self {
        Self {
            inner: Mutex::new(UridTable {
                by_uri: HashMap::new(),
                entries: Vec::new(),
            }),
        }
    }

    fn map(&self, uri: &str) -> Lv2Urid {
        let mut table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(&id) = table.by_uri.get(uri) {
            return id;
        }
        let Ok(cstr) = CString::new(uri) else {
            return 0;
        };
        let id = (table.entries.len() + 1) as Lv2Urid;
        table.entries.push(cstr);
        table.by_uri.insert(uri.to_owned(), id);
        id
    }

    fn unmap_ptr(&self, urid: Lv2Urid) -> *const c_char {
        let table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        urid.checked_sub(1)
            .and_then(|idx| table.entries.get(idx as usize))
            .map_or(null(), |c| c.as_ptr())
    }

    fn unmap_string(&self, urid: Lv2Urid) -> Option<String> {
        let table = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        urid.checked_sub(1)
            .and_then(|idx| table.entries.get(idx as usize))
            .and_then(|c| c.to_str().ok())
            .map(str::to_owned)
    }
}

unsafe extern "C" fn urid_map_cb(handle: Lv2UridMapHandle, uri: *const c_char) -> Lv2Urid {
    if handle.is_null() || uri.is_null() {
        return 0;
    }
    // SAFETY: `handle` points to `Arc<UridHost>` kept alive by `Lv2Lease`.
    let host = unsafe { &*(handle.cast::<UridHost>()) };
    // SAFETY: `uri` is a NUL-terminated C string passed by the plugin.
    let Ok(uri) = unsafe { CStr::from_ptr(uri) }.to_str() else {
        return 0;
    };
    host.map(uri)
}

unsafe extern "C" fn urid_unmap_cb(handle: Lv2UridUnmapHandle, urid: Lv2Urid) -> *const c_char {
    if handle.is_null() {
        return null();
    }
    // SAFETY: `handle` points to `Arc<UridHost>` kept alive by `Lv2Lease`.
    let host = unsafe { &*(handle.cast::<UridHost>()) };
    host.unmap_ptr(urid)
}

struct StateEntry {
    key_uri: String,
    type_uri: String,
    flags: u32,
    value: Vec<u8>,
}

struct SaveContext<'a> {
    host: &'a UridHost,
    entries: Vec<StateEntry>,
}

struct RestoreContext<'a> {
    host: &'a UridHost,
    entries: Vec<(Lv2Urid, Lv2Urid, u32, Vec<u8>)>,
}

unsafe extern "C" fn state_store_cb(
    handle: Lv2StateHandle,
    key: u32,
    value: *const c_void,
    size: usize,
    type_: u32,
    flags: u32,
) -> Lv2StateStatus {
    if handle.is_null() || (flags & LV2_STATE_IS_POD) == 0 {
        return LV2_STATE_ERR_BAD_FLAGS;
    }
    // SAFETY: `handle` points to `SaveContext` for the duration of `save()`.
    let ctx = unsafe { &mut *(handle.cast::<SaveContext<'_>>()) };
    let _ = ctx.host;
    let Some(key_uri) = ctx.host.unmap_string(key) else {
        return LV2_STATE_ERR_NO_PROPERTY;
    };
    let Some(type_uri) = ctx.host.unmap_string(type_) else {
        return LV2_STATE_ERR_NO_PROPERTY;
    };
    let bytes = if size == 0 || value.is_null() {
        Vec::new()
    } else {
        // SAFETY: plugin promises `value` is readable for `size` bytes during `store()`.
        unsafe { std::slice::from_raw_parts(value.cast::<u8>(), size) }.to_vec()
    };
    ctx.entries.push(StateEntry {
        key_uri,
        type_uri,
        flags,
        value: bytes,
    });
    LV2_STATE_SUCCESS
}

unsafe extern "C" fn state_retrieve_cb(
    handle: Lv2StateHandle,
    key: u32,
    size: *mut usize,
    type_: *mut u32,
    flags: *mut u32,
) -> *const c_void {
    if handle.is_null() {
        return null();
    }
    // SAFETY: `handle` points to `RestoreContext` for the duration of `restore()`.
    let ctx = unsafe { &*(handle.cast::<RestoreContext<'_>>()) };
    let _ = ctx.host;
    let Some((_, val_type, val_flags, bytes)) = ctx.entries.iter().find(|(k, _, _, _)| *k == key)
    else {
        return null();
    };
    // SAFETY: optional out-pointers are valid when non-null per LV2 State contract.
    unsafe {
        if !size.is_null() {
            *size = bytes.len();
        }
        if !type_.is_null() {
            *type_ = *val_type;
        }
        if !flags.is_null() {
            *flags = *val_flags;
        }
    }
    if bytes.is_empty() {
        // Return non-null sentinel for zero-byte POD values if needed, or ptr.
        bytes.as_ptr().cast()
    } else {
        bytes.as_ptr().cast()
    }
}

fn encode_state_blob(entries: &[StateEntry]) -> Vec<u8> {
    if entries.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::from(*STATE_MAGIC);
    out.extend_from_slice(&(entries.len() as u32).to_le_bytes());
    for entry in entries {
        write_str(&mut out, &entry.key_uri);
        write_str(&mut out, &entry.type_uri);
        out.extend_from_slice(&entry.flags.to_le_bytes());
        out.extend_from_slice(&(entry.value.len() as u32).to_le_bytes());
        out.extend_from_slice(&entry.value);
    }
    out
}

fn write_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
}

fn decode_state_blob(bytes: &[u8]) -> Result<Vec<StateEntry>, String> {
    if bytes.len() < 12 || &bytes[..8] != STATE_MAGIC {
        return Err("invalid LV2 state header".into());
    }
    let mut pos = 8usize;
    let count = read_u32(bytes, &mut pos)? as usize;
    if count > MAX_STATE_ENTRIES {
        return Err("LV2 state entry count exceeds limit".into());
    }
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        let key_uri = read_str(bytes, &mut pos)?;
        let type_uri = read_str(bytes, &mut pos)?;
        let flags = read_u32(bytes, &mut pos)?;
        let val_len = read_u32(bytes, &mut pos)? as usize;
        let end = pos
            .checked_add(val_len)
            .filter(|&e| e <= bytes.len())
            .ok_or("truncated LV2 state value")?;
        let value = bytes[pos..end].to_vec();
        pos = end;
        entries.push(StateEntry {
            key_uri,
            type_uri,
            flags,
            value,
        });
    }
    if pos != bytes.len() {
        return Err("trailing bytes in LV2 state blob".into());
    }
    Ok(entries)
}

fn read_u32(bytes: &[u8], pos: &mut usize) -> Result<u32, String> {
    let end = pos
        .checked_add(4)
        .filter(|&e| e <= bytes.len())
        .ok_or("truncated LV2 state integer")?;
    let val = u32::from_le_bytes(bytes[*pos..end].try_into().unwrap());
    *pos = end;
    Ok(val)
}

fn read_str(bytes: &[u8], pos: &mut usize) -> Result<String, String> {
    let len = read_u32(bytes, pos)? as usize;
    let end = pos
        .checked_add(len)
        .filter(|&e| e <= bytes.len())
        .ok_or("truncated LV2 state string")?;
    let s = std::str::from_utf8(&bytes[*pos..end])
        .map_err(|_| "invalid UTF-8 in LV2 state")?
        .to_owned();
    *pos = end;
    Ok(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_bundles_discovers_lv2_directories_and_skips_other_bundles() {
        let dir = tempfile::tempdir().unwrap();
        let lv2 = dir.path().join("gain.lv2");
        let vst3 = dir.path().join("other.vst3");
        std::fs::create_dir_all(&lv2).unwrap();
        std::fs::create_dir_all(vst3.join("nested.lv2")).unwrap();
        let found = find_bundles(dir.path());
        assert_eq!(found, vec![lv2]);
    }

    #[test]
    fn control_mapping_handles_log_integer_and_enumeration() {
        let log = ControlMapping::from_meta(&ControlPortMeta {
            name: "Freq".into(),
            min: 20.0,
            max: 20_000.0,
            default: 1000.0,
            unit: "Hz".into(),
            toggled: false,
            integer: false,
            logarithmic: true,
            enumeration: false,
            hidden: false,
            bypass: false,
            sample_rate: false,
            scale_points: vec![],
        });
        let mid = log.denormalize(0.5);
        assert!(
            (mid - (20.0_f32 * 20_000.0_f32).sqrt()).abs() < 1.0,
            "{mid}"
        );
        assert!((log.normalize(mid) - 0.5).abs() < 1e-4);

        let enum_map = ControlMapping::from_meta(&ControlPortMeta {
            name: "Mode".into(),
            min: 0.0,
            max: 2.0,
            default: 1.0,
            unit: String::new(),
            toggled: false,
            integer: true,
            logarithmic: false,
            enumeration: true,
            hidden: false,
            bypass: false,
            sample_rate: false,
            scale_points: vec![
                ("Low".into(), 0.0),
                ("Mid".into(), 1.0),
                ("High".into(), 2.0),
            ],
        });
        assert_eq!(enum_map.format_value(0.5), "Mid");
        assert_eq!(enum_map.denormalize(1.0), 2.0);
    }

    #[test]
    fn state_blob_roundtrips_and_rejects_corrupt_data() {
        let entries = vec![StateEntry {
            key_uri: "http://example.org/k".into(),
            type_uri: ATOM_FLOAT_URI.into(),
            flags: LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
            value: 0.75f32.to_le_bytes().to_vec(),
        }];
        let encoded = encode_state_blob(&entries);
        let decoded = decode_state_blob(&encoded).unwrap();
        assert_eq!(decoded.len(), 1);
        assert_eq!(decoded[0].key_uri, "http://example.org/k");
        assert_eq!(decoded[0].value, 0.75f32.to_le_bytes());
        assert!(decode_state_blob(b"bad").is_err());
    }

    #[test]
    fn wide_finite_control_bounds_do_not_overflow_and_unit_is_not_duplicated() {
        let wide = ControlMapping::from_meta(&ControlPortMeta {
            name: "Wide".into(),
            min: -3.0e38,
            max: 3.0e38,
            default: 0.0,
            unit: "dB".into(),
            toggled: false,
            integer: false,
            logarithmic: false,
            enumeration: false,
            hidden: false,
            bypass: false,
            sample_rate: false,
            scale_points: vec![],
        });
        let mid_norm = wide.normalize(0.0);
        assert!(
            mid_norm.is_finite() && (mid_norm - 0.5).abs() < 1e-5,
            "{mid_norm}"
        );
        let mid_plain = wide.denormalize(0.5);
        assert!(
            mid_plain.is_finite() && mid_plain.abs() < 1.0e32,
            "{mid_plain}"
        );
        assert!(wide.denormalize(1.0).is_finite());
        assert!(wide.denormalize(0.0).is_finite());

        let db = ControlMapping::from_meta(&ControlPortMeta {
            name: "Gain".into(),
            min: -60.0,
            max: 12.0,
            default: 0.0,
            unit: "dB".into(),
            toggled: false,
            integer: false,
            logarithmic: false,
            enumeration: false,
            hidden: false,
            bypass: false,
            sample_rate: false,
            scale_points: vec![],
        });
        let formatted = db.format_value(0.75);
        assert_eq!(formatted, "-6.00");
        assert!(!formatted.contains("dB"));
    }

    #[test]
    fn rejects_state_load_default_feature_and_oversized_state_save() {
        let dir = tempfile::tempdir().unwrap();
        let bundle = dir.path().join("default_state.lv2");
        std::fs::create_dir_all(&bundle).unwrap();
        std::fs::write(bundle.join("test.so"), b"").unwrap();
        std::fs::write(
            bundle.join("manifest.ttl"),
            r#"
@prefix lv2:   <http://lv2plug.in/ns/lv2core#> .
@prefix state: <http://lv2plug.in/ns/ext/state#> .

<http://example.org/default-state>
    a lv2:Plugin ;
    lv2:binary <test.so> ;
    lv2:requiredFeature state:loadDefaultState ;
    lv2:port [
        a lv2:AudioPort , lv2:InputPort ;
        lv2:index 0 ;
        lv2:symbol "in" ;
    ] , [
        a lv2:AudioPort , lv2:OutputPort ;
        lv2:index 1 ;
        lv2:symbol "out" ;
    ] .
"#,
        )
        .unwrap();
        let err = metadata::load_bundle(&bundle).unwrap_err();
        assert!(err.contains("state#loadDefaultState"), "{err}");

        // Over-limit state entries are rejected on save before encoding an un-restorable blob.
        let mut entries = Vec::with_capacity(MAX_STATE_ENTRIES + 1);
        for i in 0..=MAX_STATE_ENTRIES {
            entries.push(StateEntry {
                key_uri: format!("http://example.org/k{i}"),
                type_uri: ATOM_FLOAT_URI.into(),
                flags: LV2_STATE_IS_POD | LV2_STATE_IS_PORTABLE,
                value: vec![0, 0, 0, 0],
            });
        }
        assert!(entries.len() > MAX_STATE_ENTRIES);
        let blob = encode_state_blob(&entries);
        assert!(decode_state_blob(&blob).is_err());
    }
}
