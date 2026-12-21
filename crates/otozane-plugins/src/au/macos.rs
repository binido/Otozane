use super::audio::{AuAudio, RenderInput, input_callback_fn};
use super::{format_component_uid, parse_component_uid};
use crate::{Instance, PluginControl};
use otozane_core::config::{PluginFormat, PluginRef};
use otozane_core::dsp::Delay;
use otozane_core::param::ParamDesc;
use otozane_core::protocol::PluginInfo;
use std::collections::BTreeMap;
use std::ffi::{CStr, c_char, c_void};
use std::mem::MaybeUninit;
use std::ptr::{null, null_mut};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

const MAX_PARAMS: usize = 1024;
const MAX_LATENCY_FRAMES: usize = 48_000;

const K_AUDIO_UNIT_TYPE_EFFECT: u32 = u32::from_be_bytes(*b"aufx");
const K_AUDIO_COMPONENT_FLAG_IS_V3_AUDIO_UNIT: u32 = 4;
const K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC_INSTANTIATION: u32 = 8;

const K_AUDIO_UNIT_SCOPE_GLOBAL: u32 = 0;
const K_AUDIO_UNIT_SCOPE_INPUT: u32 = 1;
const K_AUDIO_UNIT_SCOPE_OUTPUT: u32 = 2;

const K_AUDIO_UNIT_PROPERTY_CLASS_INFO: u32 = 0;
const K_AUDIO_UNIT_ERR_INVALID_PROPERTY: i32 = -10879;
const K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST: u32 = 3;
const K_AUDIO_UNIT_PROPERTY_PARAMETER_INFO: u32 = 4;
const K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT: u32 = 8;
const K_AUDIO_UNIT_PROPERTY_LATENCY: u32 = 12;
const K_AUDIO_UNIT_PROPERTY_SUPPORTED_NUM_CHANNELS: u32 = 13;
const K_AUDIO_UNIT_PROPERTY_MAXIMUM_FRAMES_PER_SLICE: u32 = 14;
const K_AUDIO_UNIT_PROPERTY_PARAMETER_VALUE_STRINGS: u32 = 16;
const K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK: u32 = 23;

const K_AUDIO_FORMAT_LINEAR_PCM: u32 = u32::from_be_bytes(*b"lpcm");
const K_AUDIO_FORMAT_FLAG_IS_FLOAT: u32 = 1 << 0;
const K_AUDIO_FORMAT_FLAG_IS_PACKED: u32 = 1 << 3;
const K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED: u32 = 1 << 5;

const K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID: u32 = 1 << 0;

const K_AUDIO_UNIT_PARAMETER_UNIT_BOOLEAN: u32 = 1;
const K_AUDIO_UNIT_PARAMETER_UNIT_INDEXED: u32 = 20;

const K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE: u32 = 1 << 4;
const K_AUDIO_UNIT_PARAMETER_FLAG_PLOT_HISTORY: u32 = 1 << 14;
const K_AUDIO_UNIT_PARAMETER_FLAG_METER_READ_ONLY: u32 = 1 << 15;
const K_AUDIO_UNIT_PARAMETER_FLAG_DISPLAY_LOGARITHMIC: u32 = 1 << 22;
const K_AUDIO_UNIT_PARAMETER_FLAG_HAS_CF_NAME_STRING: u32 = 1 << 27;
const K_AUDIO_UNIT_PARAMETER_FLAG_IS_WRITABLE: u32 = 1 << 31;

const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
const K_CF_PROPERTY_LIST_IMMUTABLE: usize = 0;
const K_CF_PROPERTY_LIST_BINARY_FORMAT_V1_0: isize = 200;

type AudioComponent = *mut c_void;
type AudioComponentInstance = *mut c_void;
type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDataRef = *const c_void;
type CFPropertyListRef = *const c_void;

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioComponentDescription {
    component_type: u32,
    component_sub_type: u32,
    component_manufacturer: u32,
    component_flags: u32,
    component_flags_mask: u32,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AudioStreamBasicDescription {
    sample_rate: f64,
    format_id: u32,
    format_flags: u32,
    bytes_per_packet: u32,
    frames_per_packet: u32,
    bytes_per_frame: u32,
    channels_per_frame: u32,
    bits_per_channel: u32,
    reserved: u32,
}

impl AudioStreamBasicDescription {
    fn non_interleaved_f32(sample_rate: f64, channels: usize) -> Self {
        Self {
            sample_rate,
            format_id: K_AUDIO_FORMAT_LINEAR_PCM,
            format_flags: K_AUDIO_FORMAT_FLAG_IS_FLOAT
                | K_AUDIO_FORMAT_FLAG_IS_PACKED
                | K_AUDIO_FORMAT_FLAG_IS_NON_INTERLEAVED,
            bytes_per_packet: 4,
            frames_per_packet: 1,
            bytes_per_frame: 4,
            channels_per_frame: channels as u32,
            bits_per_channel: 32,
            reserved: 0,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
struct AUChannelInfo {
    in_channels: i16,
    out_channels: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AudioBuffer {
    pub(super) number_channels: u32,
    pub(super) data_byte_size: u32,
    pub(super) data: *mut c_void,
}

#[repr(C)]
pub(super) struct AudioBufferList2 {
    pub(super) number_buffers: u32,
    pub(super) buffers: [AudioBuffer; 2],
}

#[repr(C)]
#[derive(Clone, Copy)]
struct SMPTETime {
    subframes: i16,
    subframe_divisor: i16,
    counter: u32,
    type_: u32,
    flags: u32,
    hours: i16,
    minutes: i16,
    seconds: i16,
    frames: i16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub(super) struct AudioTimeStamp {
    sample_time: f64,
    host_time: u64,
    rate_scalar: f64,
    word_clock_time: u64,
    smpte_time: SMPTETime,
    flags: u32,
    reserved: u32,
}

impl AudioTimeStamp {
    pub(super) fn sample_time(sample_time: f64) -> Self {
        Self {
            sample_time,
            host_time: 0,
            rate_scalar: 0.0,
            word_clock_time: 0,
            smpte_time: SMPTETime {
                subframes: 0,
                subframe_divisor: 0,
                counter: 0,
                type_: 0,
                flags: 0,
                hours: 0,
                minutes: 0,
                seconds: 0,
                frames: 0,
            },
            flags: K_AUDIO_TIME_STAMP_SAMPLE_TIME_VALID,
            reserved: 0,
        }
    }
}

#[repr(C)]
struct AURenderCallbackStruct {
    input_proc: Option<
        unsafe extern "C" fn(
            *mut c_void,
            *mut u32,
            *const AudioTimeStamp,
            u32,
            u32,
            *mut AudioBufferList2,
        ) -> i32,
    >,
    input_proc_ref_con: *mut c_void,
}

#[repr(C)]
struct AudioUnitParameterInfo {
    name: [c_char; 52],
    unit_name: CFStringRef,
    clump_id: u32,
    cf_name_string: CFStringRef,
    unit: u32,
    min_value: f32,
    max_value: f32,
    default_value: f32,
    flags: u32,
}

#[link(name = "AudioToolbox", kind = "framework")]
unsafe extern "C" {
    fn AudioComponentFindNext(
        in_component: AudioComponent,
        in_desc: *const AudioComponentDescription,
    ) -> AudioComponent;
    fn AudioComponentCopyName(in_component: AudioComponent, out_name: *mut CFStringRef) -> i32;
    fn AudioComponentGetDescription(
        in_component: AudioComponent,
        out_desc: *mut AudioComponentDescription,
    ) -> i32;
    fn AudioComponentInstanceNew(
        in_component: AudioComponent,
        out_instance: *mut AudioComponentInstance,
    ) -> i32;
    fn AudioComponentInstanceDispose(in_instance: AudioComponentInstance) -> i32;
    fn AudioUnitInitialize(in_unit: AudioComponentInstance) -> i32;
    fn AudioUnitUninitialize(in_unit: AudioComponentInstance) -> i32;
    fn AudioUnitGetPropertyInfo(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        out_data_size: *mut u32,
        out_writable: *mut u8,
    ) -> i32;
    fn AudioUnitGetProperty(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        out_data: *mut c_void,
        io_data_size: *mut u32,
    ) -> i32;
    fn AudioUnitSetProperty(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        in_data: *const c_void,
        in_data_size: u32,
    ) -> i32;
    fn AudioUnitGetParameter(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        out_value: *mut f32,
    ) -> i32;
    fn AudioUnitSetParameter(
        in_unit: AudioComponentInstance,
        in_id: u32,
        in_scope: u32,
        in_element: u32,
        in_value: f32,
        in_buffer_offset_in_frames: u32,
    ) -> i32;
    fn AudioUnitRender(
        in_unit: AudioComponentInstance,
        io_action_flags: *mut u32,
        in_time_stamp: *const AudioTimeStamp,
        in_output_bus_number: u32,
        in_number_frames: u32,
        io_data: *mut c_void,
    ) -> i32;
}

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
    fn CFStringGetLength(the_string: CFStringRef) -> isize;
    fn CFStringGetMaximumSizeForEncoding(length: isize, encoding: u32) -> isize;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut c_char,
        buffer_size: isize,
        encoding: u32,
    ) -> u8;
    fn CFArrayGetCount(the_array: CFArrayRef) -> isize;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: isize) -> *const c_void;
    fn CFDataCreate(allocator: CFTypeRef, bytes: *const u8, length: isize) -> CFDataRef;
    fn CFDataGetLength(the_data: CFDataRef) -> isize;
    fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
    fn CFPropertyListCreateData(
        allocator: CFTypeRef,
        property_list: CFPropertyListRef,
        format: isize,
        options: usize,
        error: *mut CFTypeRef,
    ) -> CFDataRef;
    fn CFPropertyListCreateWithData(
        allocator: CFTypeRef,
        data: CFDataRef,
        options: usize,
        format: *mut isize,
        error: *mut CFTypeRef,
    ) -> CFPropertyListRef;
}

pub(super) unsafe fn audio_unit_set_parameter(
    unit: AudioComponentInstance,
    param_id: u32,
    value: f32,
) -> i32 {
    // SAFETY: caller ensures `unit` is a valid initialized AudioUnit.
    unsafe { AudioUnitSetParameter(unit, param_id, K_AUDIO_UNIT_SCOPE_GLOBAL, 0, value, 0) }
}

pub(super) unsafe fn audio_unit_render(
    unit: AudioComponentInstance,
    flags: *mut u32,
    timestamp: *const AudioTimeStamp,
    bus: u32,
    frames: u32,
    data: *mut c_void,
) -> i32 {
    // SAFETY: caller ensures `unit` is initialized and buffers cover `frames`.
    unsafe { AudioUnitRender(unit, flags, timestamp, bus, frames, data) }
}

pub(super) unsafe extern "C" fn render_input_callback(
    in_ref_con: *mut c_void,
    _io_action_flags: *mut u32,
    _in_time_stamp: *const AudioTimeStamp,
    in_bus_number: u32,
    in_number_frames: u32,
    io_data: *mut AudioBufferList2,
) -> i32 {
    if in_bus_number != 0 || in_ref_con.is_null() || io_data.is_null() {
        return -50; // paramErr
    }
    // SAFETY: `in_ref_con` points to the heap-allocated `RenderInput` owned by `AuAudio`,
    // which outlives `AudioUnitRender`. `io_data` is provided by the AU for this render call.
    let input = unsafe { &mut *(in_ref_con as *mut RenderInput) };
    let frames = in_number_frames as usize;
    if frames > input.max_block {
        return -50;
    }
    // SAFETY: `io_data` is valid for `number_buffers` elements (at most 2 for mono/stereo).
    let num_buffers = unsafe { (*io_data).number_buffers as usize };
    for index in 0..num_buffers {
        // SAFETY: `index < number_buffers` and `AudioBufferList2` has 2 slots; if an AU
        // unexpectedly asks for > 2 buffers we reject it.
        if index >= 2 {
            return -50;
        }
        let buf = unsafe { &mut (*io_data).buffers[index] };
        let copy_frames = frames.min(input.frames);
        if buf.data.is_null() {
            if index < input.channels {
                buf.data = input.buffers[index].as_mut_ptr().cast();
                buf.data_byte_size = (frames * std::mem::size_of::<f32>()) as u32;
            } else {
                return -50;
            }
        } else {
            // SAFETY: `buf.data` has room for at least `frames` `f32` samples.
            let dst = unsafe { std::slice::from_raw_parts_mut(buf.data.cast::<f32>(), frames) };
            if index < input.channels {
                dst[..copy_frames].copy_from_slice(&input.buffers[index][..copy_frames]);
                dst[copy_frames..].fill(0.0);
            } else {
                dst.fill(0.0);
            }
        }
    }
    0
}

pub(super) struct AuLease {
    unit: AudioComponentInstance,
    initialized: AtomicBool,
    pub(super) failed: AtomicBool,
}

impl AuLease {
    pub(super) fn unit(&self) -> AudioComponentInstance {
        self.unit
    }
}

// SAFETY: `AuLease` is shared between `AuAudio` (audio thread) and `AuControl`
// (controller thread). `AudioUnitSetParameter`/`AudioUnitGetParameter` are
// real-time-safe in AudioToolbox, and `AudioUnitUninitialize`/`AudioComponentInstanceDispose`
// run in `Drop` only after `AuAudio` has been retired back to the controller thread.
unsafe impl Send for AuLease {}
// SAFETY: see `Send` above; `unit` is never initialized, uninitialized, or
// disposed concurrently.
unsafe impl Sync for AuLease {}

impl Drop for AuLease {
    fn drop(&mut self) {
        if self.initialized.load(Ordering::Relaxed) {
            // SAFETY: `self.unit` is initialized and all audio callers have exited.
            unsafe {
                AudioUnitUninitialize(self.unit);
            }
        }
        // SAFETY: `self.unit` was created by `AudioComponentInstanceNew` and is disposed once.
        unsafe {
            AudioComponentInstanceDispose(self.unit);
        }
    }
}

#[derive(Clone)]
pub(super) struct AuParam {
    pub(super) id: u32,
    min: f32,
    max: f32,
    choices: Vec<String>,
}

impl AuParam {
    pub(super) fn plain(&self, normalized: f32) -> f32 {
        let clamped = normalized.clamp(0.0, 1.0);
        self.min + clamped * (self.max - self.min)
    }

    fn normalize(&self, plain: f32) -> f32 {
        let span = self.max - self.min;
        if span <= 0.0 || !span.is_finite() {
            return 0.0;
        }
        ((plain - self.min) / span).clamp(0.0, 1.0)
    }
}

struct AuControl {
    lease: Arc<AuLease>,
    params: Vec<AuParam>,
}

impl PluginControl for AuControl {
    fn value_text(&self, index: usize, value: f32) -> String {
        let Some(param) = self.params.get(index) else {
            return String::new();
        };
        let plain = param.plain(value);
        if !param.choices.is_empty() {
            let idx = plain.round().clamp(0.0, (param.choices.len() - 1) as f32) as usize;
            return param.choices[idx].clone();
        }
        format!("{plain:.2}")
    }

    fn set_value(&self, index: usize, value: f32) {
        if let Some(param) = self.params.get(index) {
            // SAFETY: `self.lease.unit` is initialized and `AudioUnitSetParameter` is
            // real-time/thread-safe.
            let _ =
                unsafe { audio_unit_set_parameter(self.lease.unit, param.id, param.plain(value)) };
        }
    }

    fn save_state(&self) -> Result<Option<Vec<u8>>, String> {
        let mut plist: CFPropertyListRef = null();
        let mut size = std::mem::size_of::<CFPropertyListRef>() as u32;
        // SAFETY: `self.lease.unit` is initialized and `plist` receives a +1 CFPropertyListRef.
        let status = unsafe {
            AudioUnitGetProperty(
                self.lease.unit,
                K_AUDIO_UNIT_PROPERTY_CLASS_INFO,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                0,
                (&raw mut plist).cast(),
                &mut size,
            )
        };
        if status == K_AUDIO_UNIT_ERR_INVALID_PROPERTY {
            return Ok(None);
        }
        if status != 0 || plist.is_null() {
            return Err(format!("Audio Unit failed to read ClassInfo ({status})"));
        }
        let mut error: CFTypeRef = null();
        // SAFETY: `plist` is a valid CFPropertyListRef; returned `CFDataRef` is +1 retained.
        let data = unsafe {
            CFPropertyListCreateData(
                null(),
                plist,
                K_CF_PROPERTY_LIST_BINARY_FORMAT_V1_0,
                0,
                &mut error,
            )
        };
        // SAFETY: release the ClassInfo plist regardless of serialization outcome.
        unsafe { CFRelease(plist) };
        if !error.is_null() {
            // SAFETY: release owned CFErrorRef.
            unsafe { CFRelease(error) };
        }
        if data.is_null() {
            return Err("Audio Unit failed to serialize ClassInfo".into());
        }
        // SAFETY: `data` is a valid CFDataRef.
        let bytes = unsafe {
            let len = CFDataGetLength(data).max(0) as usize;
            let ptr = CFDataGetBytePtr(data);
            let slice = if len == 0 || ptr.is_null() {
                &[]
            } else {
                std::slice::from_raw_parts(ptr, len)
            };
            let out = slice.to_vec();
            CFRelease(data);
            out
        };
        Ok(Some(bytes))
    }

    fn runtime_error(&self) -> Option<&'static str> {
        self.lease
            .failed
            .load(Ordering::Relaxed)
            .then_some("Audio Unit processing failed")
    }

    fn needs_restart(&self) -> bool {
        false
    }
}

pub fn enumerate_components() -> Vec<String> {
    let query = AudioComponentDescription {
        component_type: K_AUDIO_UNIT_TYPE_EFFECT,
        component_sub_type: 0,
        component_manufacturer: 0,
        component_flags: 0,
        component_flags_mask: 0,
    };
    let mut out = Vec::new();
    let mut current: AudioComponent = null_mut();
    loop {
        // SAFETY: `query` is a valid description; `current` is null or the previous result.
        current = unsafe { AudioComponentFindNext(current, &query) };
        if current.is_null() {
            break;
        }
        let mut desc = MaybeUninit::<AudioComponentDescription>::uninit();
        // SAFETY: `current` is non-null and `desc` is valid writable storage.
        let status = unsafe { AudioComponentGetDescription(current, desc.as_mut_ptr()) };
        if status != 0 {
            continue;
        }
        // SAFETY: `AudioComponentGetDescription` succeeded.
        let desc = unsafe { desc.assume_init() };
        if desc.component_type != K_AUDIO_UNIT_TYPE_EFFECT {
            continue;
        }
        if desc.component_flags
            & (K_AUDIO_COMPONENT_FLAG_IS_V3_AUDIO_UNIT
                | K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC_INSTANTIATION)
            != 0
        {
            continue;
        }
        out.push(format_component_uid(
            desc.component_type,
            desc.component_sub_type,
            desc.component_manufacturer,
        ));
    }
    out
}

pub fn scan(target: &str) -> Result<Vec<PluginInfo>, String> {
    let (component_type, sub_type, manufacturer) = parse_component_uid(target)?;
    if component_type != K_AUDIO_UNIT_TYPE_EFFECT {
        return Err("only AUv2 audio effects (aufx) are supported".into());
    }
    let (component, desc) = find_component(component_type, sub_type, manufacturer)?;
    let (vendor, name) = component_name(component)?;
    let instance = open_and_configure(component, 48_000.0, 2, 1024, None)?;
    // Explicitly drop the test instance cleanly.
    drop(instance);
    let uid = format_component_uid(
        desc.component_type,
        desc.component_sub_type,
        desc.component_manufacturer,
    );
    Ok(vec![PluginInfo {
        plugin: PluginRef {
            format: PluginFormat::Au,
            path: String::new(),
            uid,
            name,
            vendor,
        },
        category: "Fx".into(),
    }])
}

pub fn instantiate(
    plugin: &PluginRef,
    state: Option<&[u8]>,
    params_override: &BTreeMap<String, f32>,
    sample_rate: f32,
    channels: usize,
    max_block: usize,
) -> Result<Instance, String> {
    if !plugin.path.is_empty() {
        validate_bundle_if_present(std::path::Path::new(&plugin.path))?;
    }
    let (component_type, sub_type, manufacturer) = parse_component_uid(&plugin.uid)?;
    if component_type != K_AUDIO_UNIT_TYPE_EFFECT {
        return Err("only AUv2 audio effects (aufx) are supported".into());
    }
    let (component, _) = find_component(component_type, sub_type, manufacturer)?;
    let opened = open_and_configure(component, sample_rate as f64, channels, max_block, state)?;

    let mut params = Vec::new();
    let mut descs = Vec::new();
    let mut values = Vec::new();
    discover_parameters(opened.lease.unit, &mut params, &mut descs, &mut values);

    for (index, (param, desc)) in params.iter().zip(descs.iter()).enumerate() {
        if let Some(&saved) = params_override.get(&desc.key)
            && saved.is_finite()
        {
            let norm = saved.clamp(0.0, 1.0);
            values[index] = norm;
            // SAFETY: `opened.lease.unit` is initialized.
            let _ =
                unsafe { audio_unit_set_parameter(opened.lease.unit, param.id, param.plain(norm)) };
        }
    }

    let control = Box::new(AuControl {
        lease: opened.lease.clone(),
        params: params.clone(),
    });
    let processor = Box::new(AuAudio {
        lease: opened.lease,
        render_input: opened.render_input,
        last: values.clone(),
        params,
        output: [vec![0.0; max_block], vec![0.0; max_block]],
        dry: [Delay::new(opened.latency), Delay::new(opened.latency)],
        delayed: [vec![0.0; max_block], vec![0.0; max_block]],
        channels: opened.channels,
        max_block,
        latency: opened.latency,
        sample_time: 0.0,
        abl: AudioBufferList2 {
            number_buffers: opened.channels as u32,
            buffers: [
                AudioBuffer {
                    number_channels: 1,
                    data_byte_size: 0,
                    data: null_mut(),
                },
                AudioBuffer {
                    number_channels: 1,
                    data_byte_size: 0,
                    data: null_mut(),
                },
            ],
        },
    });
    Ok(Instance {
        processor,
        control,
        params: descs,
        values,
    })
}

fn validate_bundle_if_present(path: &std::path::Path) -> Result<(), String> {
    if !path.exists() {
        return Err(format!("{} does not exist", path.display()));
    }
    let exe = crate::vst3::au_binary_path(path)?;
    if let Some(host) = crate::vst3::macho::Arch::host() {
        let mut file = std::fs::File::open(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
        let len = file
            .metadata()
            .map_err(|e| format!("{}: {e}", exe.display()))?
            .len();
        crate::vst3::macho::check(&mut file, len, host)?;
    }
    Ok(())
}

fn find_component(
    component_type: u32,
    sub_type: u32,
    manufacturer: u32,
) -> Result<(AudioComponent, AudioComponentDescription), String> {
    let query = AudioComponentDescription {
        component_type,
        component_sub_type: sub_type,
        component_manufacturer: manufacturer,
        component_flags: 0,
        component_flags_mask: 0,
    };
    // SAFETY: `query` is a valid description.
    let component = unsafe { AudioComponentFindNext(null_mut(), &query) };
    if component.is_null() {
        return Err(format!(
            "Audio Unit component '{}' not found in system registry",
            format_component_uid(component_type, sub_type, manufacturer)
        ));
    }
    let mut desc = MaybeUninit::<AudioComponentDescription>::uninit();
    // SAFETY: `component` is non-null.
    let status = unsafe { AudioComponentGetDescription(component, desc.as_mut_ptr()) };
    if status != 0 {
        return Err(format!("AudioComponentGetDescription failed ({status})"));
    }
    // SAFETY: `AudioComponentGetDescription` succeeded.
    let desc = unsafe { desc.assume_init() };
    if desc.component_flags
        & (K_AUDIO_COMPONENT_FLAG_IS_V3_AUDIO_UNIT
            | K_AUDIO_COMPONENT_FLAG_REQUIRES_ASYNC_INSTANTIATION)
        != 0
    {
        return Err("AUv3 and async Audio Units are not supported".into());
    }
    Ok((component, desc))
}

fn component_name(component: AudioComponent) -> Result<(String, String), String> {
    let mut cf_name: CFStringRef = null();
    // SAFETY: `component` is non-null; `cf_name` receives a +1 retained CFStringRef.
    let status = unsafe { AudioComponentCopyName(component, &mut cf_name) };
    if status != 0 || cf_name.is_null() {
        return Err(format!("AudioComponentCopyName failed ({status})"));
    }
    let full = cf_string_to_rust(cf_name);
    // SAFETY: `cf_name` was retained by `AudioComponentCopyName`.
    unsafe { CFRelease(cf_name) };
    if let Some((vendor, name)) = full.split_once(": ") {
        Ok((vendor.trim().to_owned(), name.trim().to_owned()))
    } else {
        Ok((String::new(), full))
    }
}

struct OpenedAu {
    lease: Arc<AuLease>,
    render_input: Box<RenderInput>,
    channels: usize,
    latency: usize,
}

fn open_and_configure(
    component: AudioComponent,
    sample_rate: f64,
    requested_channels: usize,
    max_block: usize,
    state: Option<&[u8]>,
) -> Result<OpenedAu, String> {
    let mut unit: AudioComponentInstance = null_mut();
    // SAFETY: `component` is non-null.
    let status = unsafe { AudioComponentInstanceNew(component, &mut unit) };
    if status != 0 || unit.is_null() {
        return Err(format!("AudioComponentInstanceNew failed ({status})"));
    }
    let lease = Arc::new(AuLease {
        unit,
        initialized: AtomicBool::new(false),
        failed: AtomicBool::new(false),
    });

    let candidates = match requested_channels {
        1 => [1, 2],
        _ => [2, 1],
    };
    let supported = supported_channel_infos(unit);
    let mut chosen_channels = None;
    for ch in candidates {
        if let Some(infos) = &supported
            && !supports_channels(infos, ch as i16)
        {
            continue;
        }
        let asbd = AudioStreamBasicDescription::non_interleaved_f32(sample_rate, ch);
        let size = std::mem::size_of::<AudioStreamBasicDescription>() as u32;
        // SAFETY: `unit` is valid and `asbd` is a valid AudioStreamBasicDescription.
        let in_status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                K_AUDIO_UNIT_SCOPE_INPUT,
                0,
                (&raw const asbd).cast(),
                size,
            )
        };
        let out_status = unsafe {
            AudioUnitSetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_STREAM_FORMAT,
                K_AUDIO_UNIT_SCOPE_OUTPUT,
                0,
                (&raw const asbd).cast(),
                size,
            )
        };
        if in_status == 0 && out_status == 0 {
            chosen_channels = Some(ch);
            break;
        }
    }
    let Some(channels) = chosen_channels else {
        return Err("Audio Unit does not support 48 kHz mono or stereo f32 audio".into());
    };

    let max_frames = max_block as u32;
    // SAFETY: `unit` is valid and `max_frames` is a u32.
    let _ = unsafe {
        AudioUnitSetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_MAXIMUM_FRAMES_PER_SLICE,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            (&raw const max_frames).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };

    let mut render_input = RenderInput::new(channels, max_block);
    let cb = AURenderCallbackStruct {
        input_proc: Some(input_callback_fn()),
        input_proc_ref_con: (&raw mut *render_input).cast(),
    };
    // SAFETY: `unit` is valid and `render_input` stays pinned on the heap for `AuAudio`'s lifetime.
    let cb_status = unsafe {
        AudioUnitSetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_SET_RENDER_CALLBACK,
            K_AUDIO_UNIT_SCOPE_INPUT,
            0,
            (&raw const cb).cast(),
            std::mem::size_of::<AURenderCallbackStruct>() as u32,
        )
    };
    if cb_status != 0 {
        return Err(format!(
            "Audio Unit failed to register input callback ({cb_status})"
        ));
    }

    // SAFETY: `unit` is configured and ready for initialization.
    let init_status = unsafe { AudioUnitInitialize(unit) };
    if init_status != 0 {
        return Err(format!("AudioUnitInitialize failed ({init_status})"));
    }
    lease.initialized.store(true, Ordering::Relaxed);

    if let Some(bytes) = state {
        restore_class_info(unit, bytes)?;
    }

    let latency = read_latency_frames(unit, sample_rate)?;

    Ok(OpenedAu {
        lease,
        render_input,
        channels,
        latency,
    })
}

fn supported_channel_infos(unit: AudioComponentInstance) -> Option<Vec<AUChannelInfo>> {
    let mut size: u32 = 0;
    // SAFETY: `unit` is valid.
    let status = unsafe {
        AudioUnitGetPropertyInfo(
            unit,
            K_AUDIO_UNIT_PROPERTY_SUPPORTED_NUM_CHANNELS,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            &mut size,
            null_mut(),
        )
    };
    if status != 0 || size == 0 {
        return None;
    }
    let count = size as usize / std::mem::size_of::<AUChannelInfo>();
    let mut infos = vec![
        AUChannelInfo {
            in_channels: 0,
            out_channels: 0,
        };
        count
    ];
    let mut actual_size = size;
    // SAFETY: `infos` has `count` elements matching `actual_size`.
    let get_status = unsafe {
        AudioUnitGetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_SUPPORTED_NUM_CHANNELS,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            infos.as_mut_ptr().cast(),
            &mut actual_size,
        )
    };
    if get_status != 0 {
        return None;
    }
    let actual_count = actual_size as usize / std::mem::size_of::<AUChannelInfo>();
    infos.truncate(actual_count);
    Some(infos)
}

fn supports_channels(infos: &[AUChannelInfo], ch: i16) -> bool {
    infos
        .iter()
        .any(|info| match (info.in_channels, info.out_channels) {
            (-1, -1) | (-1, -2) | (-2, -1) => true,
            (-1, out_ch) | (-2, out_ch) => out_ch == ch,
            (in_ch, -1) | (in_ch, -2) => in_ch == ch,
            (in_ch, out_ch) => in_ch == ch && out_ch == ch,
        })
}

fn restore_class_info(unit: AudioComponentInstance, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("Audio Unit state is empty".into());
    }
    // SAFETY: `bytes` is a valid slice for the duration of `CFDataCreate`.
    let data = unsafe { CFDataCreate(null(), bytes.as_ptr(), bytes.len() as isize) };
    if data.is_null() {
        return Err("failed to allocate CFData for Audio Unit state".into());
    }
    let mut error: CFTypeRef = null();
    // SAFETY: `data` is a valid CFDataRef.
    let plist = unsafe {
        CFPropertyListCreateWithData(
            null(),
            data,
            K_CF_PROPERTY_LIST_IMMUTABLE,
            null_mut(),
            &mut error,
        )
    };
    // SAFETY: release `data` now that `CFPropertyListCreateWithData` is done.
    unsafe { CFRelease(data) };
    if !error.is_null() {
        unsafe { CFRelease(error) };
    }
    if plist.is_null() {
        return Err("invalid Audio Unit ClassInfo state".into());
    }
    // SAFETY: `plist` is a valid CFPropertyListRef; `AudioUnitSetProperty` does not take ownership.
    let status = unsafe {
        AudioUnitSetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_CLASS_INFO,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            (&raw const plist).cast(),
            std::mem::size_of::<CFPropertyListRef>() as u32,
        )
    };
    // SAFETY: release `plist`.
    unsafe { CFRelease(plist) };
    if status != 0 {
        return Err(format!("Audio Unit failed to restore ClassInfo ({status})"));
    }
    Ok(())
}

fn read_latency_frames(unit: AudioComponentInstance, sample_rate: f64) -> Result<usize, String> {
    let mut seconds: f64 = 0.0;
    let mut size = std::mem::size_of::<f64>() as u32;
    // SAFETY: `unit` is initialized.
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_LATENCY,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            (&raw mut seconds).cast(),
            &mut size,
        )
    };
    if status != 0 || !seconds.is_finite() || seconds <= 0.0 {
        return Ok(0);
    }
    let frames = (seconds * sample_rate).round();
    if !frames.is_finite() || frames > MAX_LATENCY_FRAMES as f64 {
        return Err(format!(
            "Audio Unit reported latency {frames:.0} frames exceeds the 1s limit"
        ));
    }
    Ok(frames as usize)
}

fn discover_parameters(
    unit: AudioComponentInstance,
    params: &mut Vec<AuParam>,
    descs: &mut Vec<ParamDesc>,
    values: &mut Vec<f32>,
) {
    let mut size: u32 = 0;
    // SAFETY: `unit` is initialized.
    let info_status = unsafe {
        AudioUnitGetPropertyInfo(
            unit,
            K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            &mut size,
            null_mut(),
        )
    };
    if info_status != 0 || size == 0 {
        return;
    }
    let count = (size as usize / std::mem::size_of::<u32>()).min(MAX_PARAMS);
    let mut ids = vec![0u32; count];
    let mut actual_size = (count * std::mem::size_of::<u32>()) as u32;
    // SAFETY: `ids` has room for `count` u32 IDs.
    let list_status = unsafe {
        AudioUnitGetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_PARAMETER_LIST,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            0,
            ids.as_mut_ptr().cast(),
            &mut actual_size,
        )
    };
    if list_status != 0 {
        return;
    }
    let actual_count = (actual_size as usize / std::mem::size_of::<u32>()).min(count);
    for &param_id in &ids[..actual_count] {
        let mut pinfo = MaybeUninit::<AudioUnitParameterInfo>::zeroed();
        let mut pinfo_size = std::mem::size_of::<AudioUnitParameterInfo>() as u32;
        // SAFETY: `pinfo` is zero-initialized storage for `AudioUnitParameterInfo`.
        let status = unsafe {
            AudioUnitGetProperty(
                unit,
                K_AUDIO_UNIT_PROPERTY_PARAMETER_INFO,
                K_AUDIO_UNIT_SCOPE_GLOBAL,
                param_id,
                pinfo.as_mut_ptr().cast(),
                &mut pinfo_size,
            )
        };
        if status != 0 {
            continue;
        }
        // SAFETY: `AudioUnitGetProperty` succeeded.
        let pinfo = unsafe { pinfo.assume_init() };
        let release_cf = pinfo.flags & K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE != 0;
        let name = if pinfo.flags & K_AUDIO_UNIT_PARAMETER_FLAG_HAS_CF_NAME_STRING != 0
            && !pinfo.cf_name_string.is_null()
        {
            let s = cf_string_to_rust(pinfo.cf_name_string);
            if release_cf {
                // SAFETY: `K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE` grants +1 ownership.
                unsafe { CFRelease(pinfo.cf_name_string) };
            }
            s
        } else {
            // SAFETY: `pinfo.name` is a 52-byte C string buffer; bound the search to 52 bytes.
            let bytes: &[u8] =
                unsafe { std::slice::from_raw_parts(pinfo.name.as_ptr().cast(), pinfo.name.len()) };
            let len = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
            String::from_utf8_lossy(&bytes[..len]).into_owned()
        };
        if release_cf && !pinfo.unit_name.is_null() {
            // SAFETY: `K_AUDIO_UNIT_PARAMETER_FLAG_CF_NAME_RELEASE` grants +1 ownership.
            unsafe { CFRelease(pinfo.unit_name) };
        }

        if pinfo.flags & K_AUDIO_UNIT_PARAMETER_FLAG_IS_WRITABLE == 0
            || pinfo.flags
                & (K_AUDIO_UNIT_PARAMETER_FLAG_METER_READ_ONLY
                    | K_AUDIO_UNIT_PARAMETER_FLAG_PLOT_HISTORY)
                != 0
        {
            continue;
        }
        if !pinfo.min_value.is_finite()
            || !pinfo.max_value.is_finite()
            || pinfo.max_value <= pinfo.min_value
        {
            continue;
        }
        let choices = if pinfo.unit == K_AUDIO_UNIT_PARAMETER_UNIT_INDEXED {
            parameter_value_strings(unit, param_id)
        } else {
            Vec::new()
        };
        let steps = if pinfo.unit == K_AUDIO_UNIT_PARAMETER_UNIT_BOOLEAN {
            1
        } else if !choices.is_empty() {
            choices.len().saturating_sub(1) as u32
        } else if pinfo.unit == K_AUDIO_UNIT_PARAMETER_UNIT_INDEXED {
            (pinfo.max_value - pinfo.min_value).round().max(1.0) as u32
        } else {
            0
        };
        let param = AuParam {
            id: param_id,
            min: pinfo.min_value,
            max: pinfo.max_value,
            choices: choices.clone(),
        };
        let default = if pinfo.default_value.is_finite() {
            param.normalize(pinfo.default_value)
        } else {
            0.0
        };
        let mut current = pinfo.default_value;
        // SAFETY: `unit` is initialized.
        let _ = unsafe {
            AudioUnitGetParameter(unit, param_id, K_AUDIO_UNIT_SCOPE_GLOBAL, 0, &mut current)
        };
        let initial = if current.is_finite() {
            param.normalize(current)
        } else {
            default
        };
        descs.push(ParamDesc {
            key: format!("0:0:{param_id}"),
            name: if name.is_empty() {
                format!("Parameter {param_id}")
            } else {
                name
            },
            min: 0.0,
            max: 1.0,
            default,
            steps,
            unit: String::new(),
            log: pinfo.flags & K_AUDIO_UNIT_PARAMETER_FLAG_DISPLAY_LOGARITHMIC != 0,
            choices,
        });
        params.push(param);
        values.push(initial);
    }
}

fn parameter_value_strings(unit: AudioComponentInstance, param_id: u32) -> Vec<String> {
    let mut array: CFArrayRef = null();
    let mut size = std::mem::size_of::<CFArrayRef>() as u32;
    // SAFETY: `unit` is initialized; `array` receives a +1 retained CFArrayRef.
    let status = unsafe {
        AudioUnitGetProperty(
            unit,
            K_AUDIO_UNIT_PROPERTY_PARAMETER_VALUE_STRINGS,
            K_AUDIO_UNIT_SCOPE_GLOBAL,
            param_id,
            (&raw mut array).cast(),
            &mut size,
        )
    };
    if status != 0 || array.is_null() {
        return Vec::new();
    }
    // SAFETY: `array` is a valid CFArrayRef of CFStringRefs.
    let count = unsafe { CFArrayGetCount(array) };
    let mut out = Vec::with_capacity(count.max(0) as usize);
    for idx in 0..count {
        // SAFETY: `idx` is within `0..count`.
        let item = unsafe { CFArrayGetValueAtIndex(array, idx) };
        if !item.is_null() {
            out.push(cf_string_to_rust(item));
        }
    }
    // SAFETY: release the +1 CFArrayRef returned by `AudioUnitGetProperty`.
    unsafe { CFRelease(array) };
    out
}

fn cf_string_to_rust(s: CFStringRef) -> String {
    if s.is_null() {
        return String::new();
    }
    // SAFETY: `s` is a valid CFStringRef.
    let len = unsafe { CFStringGetLength(s) };
    let max_bytes = unsafe { CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) };
    if max_bytes <= 0 {
        return String::new();
    }
    let mut buf = vec![0u8; max_bytes as usize + 1];
    // SAFETY: `buf` has `max_bytes + 1` bytes for the NUL-terminated UTF-8 output.
    let ok = unsafe {
        CFStringGetCString(
            s,
            buf.as_mut_ptr().cast(),
            buf.len() as isize,
            K_CF_STRING_ENCODING_UTF8,
        )
    };
    if ok == 0 {
        return String::new();
    }
    // SAFETY: `CFStringGetCString` NUL-terminates `buf` on success.
    unsafe { CStr::from_ptr(buf.as_ptr().cast()) }
        .to_string_lossy()
        .into_owned()
}
