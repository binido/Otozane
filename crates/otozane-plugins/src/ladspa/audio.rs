//! Real-time LADSPA audio processor with preallocated port buffers.

use super::ControlMapping;
use super::ffi::{LadspaDescriptor, LadspaHandle};
use super::module::Module;
use otozane_core::effects::Processor;
use std::ffi::c_ulong;
use std::sync::Arc;

pub(super) struct LadspaLease {
    pub(super) handle: LadspaHandle,
    pub(super) descriptor: *const LadspaDescriptor,
    pub(super) run: unsafe extern "C" fn(LadspaHandle, c_ulong),
    pub(super) activated: bool,
    pub(super) _module: Arc<Module>,
}

// SAFETY: `LadspaLease` is exclusively owned by `LadspaAudio`, moved once from the
// controller thread to the audio thread after setup, and returned to the controller
// thread for `Drop` via the engine's garbage queue.
unsafe impl Send for LadspaLease {}

impl Drop for LadspaLease {
    fn drop(&mut self) {
        // SAFETY: `self.descriptor` and `self.handle` stay valid until `cleanup` returns,
        // and `LadspaAudio` drops `lease` before freeing any connected port buffers.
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

pub(super) struct LadspaAudio {
    // Field order matters: `lease` must drop first so `deactivate`/`cleanup` run
    // while every connected port buffer below is still allocated at its original address.
    pub(super) lease: LadspaLease,
    pub(super) plugin_inputs: usize,
    pub(super) plugin_outputs: usize,
    pub(super) latency: usize,
    pub(super) input_buffers: [Box<[f32]>; 2],
    pub(super) output_buffers: [Box<[f32]>; 2],
    pub(super) control_in: Box<[f32]>,
    pub(super) control_out: Box<[f32]>,
    pub(super) param_ports: Vec<(usize, ControlMapping)>,
}

// SAFETY: `LadspaAudio` exclusively owns its `LadspaLease` and preallocated buffers.
unsafe impl Send for LadspaAudio {}

impl LadspaAudio {
    pub(super) fn activate(&mut self) {
        // SAFETY: all ports are connected to preallocated buffers owned by `self`.
        unsafe {
            if let Some(activate) = (*self.lease.descriptor).activate {
                activate(self.lease.handle);
                self.lease.activated = true;
            }
        }
    }

    /// Probes initial latency from a recognized latency control output port off the callback.
    pub(super) fn probe_latency(
        &mut self,
        slot: usize,
        max_block: usize,
        max_latency_frames: usize,
        plugin_name: &str,
    ) -> Result<(), String> {
        let mut reported = self.control_out[slot];
        if (!reported.is_finite() || reported <= 0.0) && max_block >= 1 {
            // Many LADSPA plugins (including DPF) only populate their latency output
            // port during `run()`. Prime 1 silent frame off the callback, then reset.
            for buf in self.input_buffers.iter_mut().take(self.plugin_inputs) {
                buf[0] = 0.0;
            }
            for buf in self.output_buffers.iter_mut().take(self.plugin_outputs) {
                buf[0] = 0.0;
            }
            // SAFETY: all ports are connected and `self` is activated if required.
            unsafe { (self.lease.run)(self.lease.handle, 1) };
            reported = self.control_out[slot];
            // Reset DSP state cleanly after priming so the first live block starts fresh.
            // SAFETY: `deactivate` / `activate` follow the LADSPA lifecycle contract.
            unsafe {
                let desc = &*self.lease.descriptor;
                if self.lease.activated {
                    if let Some(deactivate) = desc.deactivate {
                        deactivate(self.lease.handle);
                    }
                    self.lease.activated = false;
                    if let Some(activate) = desc.activate {
                        activate(self.lease.handle);
                        self.lease.activated = true;
                    }
                }
            }
            for buf in self.output_buffers.iter_mut().take(self.plugin_outputs) {
                buf[0] = 0.0;
            }
        }
        if reported.is_finite() && reported > 0.0 {
            let rounded = reported.round();
            if rounded > max_latency_frames as f32 {
                return Err(format!(
                    "LADSPA plugin '{plugin_name}' reports {} frames of latency, exceeding the {max_latency_frames}-frame limit",
                    rounded as u64
                ));
            }
            self.latency = rounded as usize;
        }
        Ok(())
    }
}

impl Processor for LadspaAudio {
    fn process(&mut self, channels: &mut [&mut [f32]], values: &[f32]) {
        let frames = channels.first().map_or(0, |c| c.len());
        if frames == 0
            || frames > self.input_buffers[0].len()
            || channels.iter().any(|c| c.len() < frames)
        {
            return;
        }

        // Update connected control input cells in place from normalized engine values.
        for ((slot_idx, mapping), &norm) in self.param_ports.iter().zip(values.iter()) {
            self.control_in[*slot_idx] = mapping.denormalize(norm);
        }

        let stereo = channels.len() >= 2;
        if self.plugin_inputs == 1 && stereo {
            for (dst, (&left, &right)) in self.input_buffers[0][..frames].iter_mut().zip(
                channels[0][..frames]
                    .iter()
                    .zip(channels[1][..frames].iter()),
            ) {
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
        // `frames <= max_block`, separate input/output buffers honor `INPLACE_BROKEN`, and
        // `lease` keeps the handle and module alive for the entire call.
        unsafe {
            (self.lease.run)(self.lease.handle, frames as c_ulong);
        }

        if self.plugin_outputs == 2 && !stereo {
            let (left, right) = (
                &self.output_buffers[0][..frames],
                &self.output_buffers[1][..frames],
            );
            for (dst, (&l, &r)) in channels[0][..frames]
                .iter_mut()
                .zip(left.iter().zip(right.iter()))
            {
                *dst = (l + r) * 0.5;
            }
        } else {
            for (idx, ch) in channels.iter_mut().enumerate().take(2) {
                let src = if self.plugin_outputs == 2 { idx } else { 0 };
                ch[..frames].copy_from_slice(&self.output_buffers[src][..frames]);
            }
        }
    }

    fn latency(&self) -> usize {
        self.latency
    }
}
