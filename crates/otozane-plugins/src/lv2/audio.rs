//! Real-time LV2 audio processor with preallocated port buffers.

use super::ControlMapping;
use super::ffi::{Lv2Descriptor, Lv2Handle, Lv2UridMap, Lv2UridUnmap};
use super::module::Module;
use otozane_core::effects::Processor;
use std::sync::Arc;

pub(super) struct Lv2Lease {
    pub(super) handle: Lv2Handle,
    pub(super) descriptor: *const Lv2Descriptor,
    pub(super) run: unsafe extern "C" fn(Lv2Handle, u32),
    pub(super) activated: bool,
    pub(super) _urid_map: Box<Lv2UridMap>,
    pub(super) _urid_unmap: Box<Lv2UridUnmap>,
    pub(super) _urid_host: Arc<super::UridHost>,
    pub(super) _module: Arc<Module>,
}

// SAFETY: `Lv2Handle` and `Lv2Descriptor` are only called on the audio thread via `run`
// while active, and `deactivate`/`cleanup` run in `Drop` after all `Arc` clones are released.
unsafe impl Send for Lv2Lease {}
// SAFETY: `Lv2Lease` only shares immutable metadata across threads; `run` has a sole audio caller.
unsafe impl Sync for Lv2Lease {}

impl Drop for Lv2Lease {
    fn drop(&mut self) {
        // SAFETY: `self.descriptor` and `self.handle` remain valid until cleanup completes.
        unsafe {
            let desc = &*self.descriptor;
            if self.activated
                && let Some(deactivate) = desc.deactivate
            {
                deactivate(self.handle);
            }
            if let Some(cleanup) = desc.cleanup {
                cleanup(self.handle);
            }
        }
    }
}

pub(super) struct Lv2Audio {
    pub(super) lease: Arc<Lv2Lease>,
    pub(super) plugin_inputs: usize,
    pub(super) plugin_outputs: usize,
    pub(super) latency: usize,
    pub(super) input_buffers: [Box<[f32]>; 2],
    pub(super) output_buffers: [Box<[f32]>; 2],
    pub(super) _control_in: Box<[f32]>,
    pub(super) _control_out: Box<[f32]>,
    pub(super) param_ports: Vec<(usize, ControlMapping)>,
}

// SAFETY: `Lv2Audio` owns its preallocated buffers and has exclusive audio-thread access to `run`.
unsafe impl Send for Lv2Audio {}

impl Processor for Lv2Audio {
    fn process(&mut self, channels: &mut [&mut [f32]], values: &[f32]) {
        let frames = channels.first().map_or(0, |c| c.len());
        if frames == 0 || frames > self.input_buffers[0].len() {
            return;
        }

        // Update connected control input cells in place from normalized engine values.
        for ((slot_idx, mapping), &norm) in self.param_ports.iter().zip(values.iter()) {
            self._control_in[*slot_idx] = mapping.denormalize(norm);
        }

        let stereo = channels.len() >= 2;
        if self.plugin_inputs == 1 && stereo {
            for (dst, (&left, &right)) in self.input_buffers[0][..frames]
                .iter_mut()
                .zip(channels[0].iter().zip(channels[1].iter()))
            {
                *dst = (left + right) * 0.5;
            }
        } else {
            for (idx, buf) in self
                .input_buffers
                .iter_mut()
                .take(self.plugin_inputs)
                .enumerate()
            {
                let src = if stereo { idx } else { 0 };
                buf[..frames].copy_from_slice(&channels[src][..frames]);
            }
        }

        for buf in self.output_buffers.iter_mut().take(self.plugin_outputs) {
            buf[..frames].fill(0.0);
        }

        // SAFETY: all ports were connected to these preallocated buffers before activation,
        // `frames <= max_block`, and `lease` keeps the handle and module alive.
        unsafe {
            (self.lease.run)(self.lease.handle, frames as u32);
        }

        if self.plugin_outputs == 2 && !stereo {
            let (left, right) = (
                &self.output_buffers[0][..frames],
                &self.output_buffers[1][..frames],
            );
            for (dst, (&l, &r)) in channels[0].iter_mut().zip(left.iter().zip(right.iter())) {
                *dst = (l + r) * 0.5;
            }
        } else {
            for (idx, ch) in channels.iter_mut().enumerate() {
                let src = if self.plugin_outputs == 2 { idx } else { 0 };
                ch[..frames].copy_from_slice(&self.output_buffers[src][..frames]);
            }
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }
}
