use super::macos::{
    AuLease, AuParam, AudioBuffer, AudioBufferList2, AudioTimeStamp, audio_unit_render,
    audio_unit_set_parameter, render_input_callback,
};
use otozane_core::dsp::Delay;
use otozane_core::effects::Processor;
use std::sync::Arc;
use std::sync::atomic::Ordering;

pub(super) struct RenderInput {
    pub(super) buffers: [Vec<f32>; 2],
    pub(super) frames: usize,
    pub(super) channels: usize,
    pub(super) max_block: usize,
}

impl RenderInput {
    pub(super) fn new(channels: usize, max_block: usize) -> Box<Self> {
        Box::new(Self {
            buffers: [vec![0.0; max_block], vec![0.0; max_block]],
            frames: 0,
            channels,
            max_block,
        })
    }
}

pub(super) struct AuAudio {
    pub(super) lease: Arc<AuLease>,
    pub(super) render_input: Box<RenderInput>,
    pub(super) params: Vec<AuParam>,
    pub(super) last: Vec<f32>,
    pub(super) output: [Vec<f32>; 2],
    pub(super) dry: [Delay; 2],
    pub(super) delayed: [Vec<f32>; 2],
    pub(super) channels: usize,
    pub(super) max_block: usize,
    pub(super) latency: usize,
    pub(super) sample_time: f64,
    pub(super) abl: AudioBufferList2,
}

// SAFETY: `AuAudio` is moved to the audio thread on chain activation and
// retired back to the controller thread on removal; it is never accessed
// concurrently from two threads. `AuLease` owns the `AudioUnit` and keeps it
// alive until both `AuAudio` and `AuControl` are dropped on the controller thread.
unsafe impl Send for AuAudio {}

impl Processor for AuAudio {
    fn process(&mut self, channels: &mut [&mut [f32]], values: &[f32]) {
        let frames = channels[0].len();
        if frames == 0 || frames > self.max_block {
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
            for (dst, (&left, &right)) in self.render_input.buffers[0][..frames]
                .iter_mut()
                .zip(channels[0].iter().zip(channels[1].iter()))
            {
                *dst = (left + right) * 0.5;
            }
        } else {
            for (index, input) in self
                .render_input
                .buffers
                .iter_mut()
                .take(self.channels)
                .enumerate()
            {
                let source = if stereo { index } else { 0 };
                input[..frames].copy_from_slice(&channels[source][..frames]);
            }
        }
        self.render_input.frames = frames;

        for ((param, last), &value) in self.params.iter().zip(&mut self.last).zip(values) {
            if value != *last {
                let plain = param.plain(value);
                // SAFETY: `self.lease.unit` is initialized and `AudioUnitSetParameter`
                // is documented `CA_REALTIME_API`.
                let _ = unsafe { audio_unit_set_parameter(self.lease.unit(), param.id, plain) };
                *last = value;
            }
        }

        let byte_size = std::mem::size_of_val(channels[0]) as u32;
        self.abl.number_buffers = self.channels as u32;
        for (index, buf) in self.output.iter_mut().take(self.channels).enumerate() {
            buf[..frames].fill(0.0);
            self.abl.buffers[index] = AudioBuffer {
                number_channels: 1,
                data_byte_size: byte_size,
                data: buf.as_mut_ptr().cast(),
            };
        }

        let mut flags: u32 = 0;
        let timestamp = AudioTimeStamp::sample_time(self.sample_time);
        // SAFETY: `self.lease.unit` is initialized, `self.render_input` is pinned on
        // the heap and valid for the duration of this call, and `self.abl` points
        // to preallocated output buffers of at least `frames` samples.
        let status = unsafe {
            audio_unit_render(
                self.lease.unit(),
                &mut flags,
                &timestamp,
                0,
                frames as u32,
                (&raw mut self.abl).cast(),
            )
        };
        self.sample_time += frames as f64;

        if status != 0 {
            self.last.fill(f32::NAN);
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
            let (left, right) = (&self.output[0][..frames], &self.output[1][..frames]);
            for (dst, (&l, &r)) in channels[0].iter_mut().zip(left.iter().zip(right)) {
                *dst = (l + r) * 0.5;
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

pub(super) fn input_callback_fn() -> unsafe extern "C" fn(
    *mut std::ffi::c_void,
    *mut u32,
    *const AudioTimeStamp,
    u32,
    u32,
    *mut AudioBufferList2,
) -> i32 {
    render_input_callback
}
