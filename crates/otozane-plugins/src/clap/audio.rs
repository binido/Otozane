use super::{AudioLease, Parameter, audio_thread};
use clap_sys::audio_buffer::clap_audio_buffer;
use clap_sys::events::*;
use clap_sys::process::{CLAP_PROCESS_CONTINUE, CLAP_PROCESS_SLEEP, clap_process};
use otozane_core::dsp::Delay;
use otozane_core::effects::Processor;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) struct Audio {
    pub(super) lease: Arc<AudioLease>,
    pub(super) params: Vec<Parameter>,
    pub(super) last: Vec<f64>,
    pub(super) events: Vec<clap_event_param_value>,
    pub(super) input: [Vec<f32>; 2],
    pub(super) output: [Vec<f32>; 2],
    pub(super) dry: [Delay; 2],
    pub(super) delayed: [Vec<f32>; 2],
    pub(super) channels: usize,
    pub(super) latency: usize,
    pub(super) steady_time: i64,
}

impl Processor for Audio {
    fn process(&mut self, channels: &mut [&mut [f32]], values: &[f32]) {
        let frames = channels[0].len();
        if frames == 0 || frames > self.input[0].len() {
            return;
        }

        if self.latency != 0 {
            for (index, channel) in channels.iter().enumerate() {
                for (dst, &sample) in self.delayed[index].iter_mut().zip(channel.iter()) {
                    *dst = self.dry[index].tick(sample);
                }
            }
        }
        let stereo = channels.len() == 2;
        if self.channels == 1 && stereo {
            for (dst, (&left, &right)) in self.input[0]
                .iter_mut()
                .zip(channels[0].iter().zip(channels[1].iter()))
            {
                *dst = (left + right) * 0.5;
            }
        } else {
            for (index, input) in self.input.iter_mut().take(self.channels).enumerate() {
                let source = if stereo { index } else { 0 };
                input[..frames].copy_from_slice(channels[source]);
            }
        }

        self.events.clear();
        for ((param, last), &value) in self.params.iter().zip(&mut self.last).zip(values) {
            let value = param.plain(value);
            if value != *last {
                self.events.push(param.event(value));
                *last = value;
            }
        }
        let mut input_ptrs = self.input.each_mut().map(Vec::as_mut_ptr);
        let mut output_ptrs = self.output.each_mut().map(Vec::as_mut_ptr);
        for channel in self.output.iter_mut().take(self.channels) {
            channel[..frames].fill(0.0);
        }
        let input = buffer(&mut input_ptrs, self.channels);
        let mut output = buffer(&mut output_ptrs, self.channels);
        let mut events = self.events.as_slice();
        let process = clap_process {
            steady_time: self.steady_time,
            frames_count: frames as u32,
            transport: std::ptr::null(),
            audio_inputs: &input,
            audio_outputs: &mut output,
            audio_inputs_count: 1,
            audio_outputs_count: 1,
            in_events: &input_events(&mut events),
            out_events: &OUTPUT_EVENTS,
        };
        // SAFETY: the lease keeps the plugin alive, this is its sole audio caller,
        // and pointers address preallocated planes and events for this call only.
        let result = audio_thread(self.lease.host, || unsafe {
            (self.lease.process)(self.lease.plugin.as_ptr(), &process)
        });
        self.steady_time = self.steady_time.saturating_add(frames as i64);
        if !(CLAP_PROCESS_CONTINUE..=CLAP_PROCESS_SLEEP).contains(&result) {
            self.last.fill(f64::NAN);
            self.lease.failed.store(true, Ordering::Relaxed);
            if self.latency != 0 {
                for (index, channel) in channels.iter_mut().enumerate() {
                    channel.copy_from_slice(&self.delayed[index][..frames]);
                }
            }
            return;
        }

        self.lease.failed.store(false, Ordering::Relaxed);
        if self.channels == 2 && !stereo {
            let (left, right) = (&self.output[0], &self.output[1]);
            for (dst, (&left, &right)) in channels[0].iter_mut().zip(left.iter().zip(right)) {
                *dst = (left + right) * 0.5;
            }
        } else {
            for (index, channel) in channels.iter_mut().enumerate() {
                let source = if self.channels == 2 { index } else { 0 };
                channel.copy_from_slice(&self.output[source][..frames]);
            }
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }
}

fn buffer(pointers: &mut [*mut f32; 2], channels: usize) -> clap_audio_buffer {
    clap_audio_buffer {
        data32: pointers.as_mut_ptr(),
        data64: null_mut(),
        channel_count: channels as u32,
        latency: 0,
        constant_mask: 0,
    }
}

pub(super) fn input_events(events: &mut &[clap_event_param_value]) -> clap_input_events {
    clap_input_events {
        ctx: std::ptr::from_mut(events).cast(),
        size: Some(event_count),
        get: Some(get_event),
    }
}

unsafe extern "C" fn event_count(list: *const clap_input_events) -> u32 {
    // SAFETY: the caller passes a list built by input_events with its slice still live.
    let events = unsafe { &*(*list).ctx.cast::<&[clap_event_param_value]>() };
    events.len() as u32
}

unsafe extern "C" fn get_event(
    list: *const clap_input_events,
    index: u32,
) -> *const clap_event_header {
    // SAFETY: as for event_count. Returning only a header pointer preserves the full event.
    let events = unsafe { &*(*list).ctx.cast::<&[clap_event_param_value]>() };
    events
        .get(index as usize)
        .map_or(std::ptr::null(), |event| &event.header)
}

pub(super) const OUTPUT_EVENTS: clap_output_events = clap_output_events {
    ctx: std::ptr::null_mut(),
    try_push: Some(accept_output_event),
};

unsafe extern "C" fn accept_output_event(
    _: *const clap_output_events,
    _: *const clap_event_header,
) -> bool {
    // This host does not route output automation, note or MIDI events.
    true
}

pub(super) fn event(param_id: u32, value: f64) -> clap_event_param_value {
    clap_event_param_value {
        header: clap_event_header {
            size: std::mem::size_of::<clap_event_param_value>() as u32,
            time: 0,
            space_id: CLAP_CORE_EVENT_SPACE_ID,
            type_: CLAP_EVENT_PARAM_VALUE,
            flags: CLAP_EVENT_DONT_RECORD,
        },
        param_id,
        cookie: null_mut::<c_void>(),
        note_id: -1,
        port_index: -1,
        channel: -1,
        key: -1,
        value,
    }
}
