//! Real-time engine and its non-real-time controller.

use crate::config::EffectConfig;
use crate::effects::{EffectKind, Processor};
use crate::param::{AtomicF32, ParamDesc};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

/// Maximum channels processed by the engine.
pub const MAX_CHANNELS: usize = 2;
/// Frames processed per internal block; larger host buffers are split.
pub const MAX_BLOCK: usize = 1024;
/// Length of the crossfade used for enable/disable, in frames (10 ms).
const FADE_FRAMES: f32 = 480.0;
/// Anything beyond this is not audio. A plugin can emit `f32::MAX`, which
/// overflows biquad state even though it is finite; clamp it at the boundary.
const SAMPLE_LIMIT: f32 = 1.0e6;

/// State shared between the controller and one effect instance.
#[derive(Debug)]
pub struct SlotShared {
    pub id: u64,
    pub kind: EffectKind,
    pub enabled: AtomicBool,
    pub params: Box<[AtomicF32]>,
    pub meter: AtomicF32,
}

/// Engine-wide state readable from any thread.
#[derive(Debug, Default)]
pub struct EngineShared {
    pub processing_enabled: AtomicBool,
    /// Peak absolute sample since the last read (read with `swap(0.0)`).
    pub input_peak: AtomicF32,
    pub output_peak: AtomicF32,
    /// Total latency of the active chain, in frames.
    pub latency_frames: AtomicU32,
    /// Number of `process` calls, useful to see whether audio is flowing.
    pub blocks: AtomicU64,
}

struct Slot {
    tap: Option<crate::spectrum::Tap>,
    shared: Arc<SlotShared>,
    processor: Box<dyn Processor>,
    values: Vec<f32>,
    /// Current wet amount, ramped towards 0 or 1.
    mix: f32,
    /// Frames to keep the output dry after resuming from a full bypass, so
    /// the fade-in starts once the processor's latency holds fresh audio.
    warmup: usize,
    latency: usize,
    dry: [Vec<f32>; MAX_CHANNELS],
    dry_delay: [crate::dsp::Delay; MAX_CHANNELS],
}

impl Slot {
    fn new(shared: Arc<SlotShared>, processor: Box<dyn Processor>) -> Self {
        let latency = processor.latency();
        let enabled = shared.enabled.load(Ordering::Relaxed);
        Self {
            tap: None,
            values: vec![0.0; shared.params.len()],
            shared,
            processor,
            mix: if enabled { 1.0 } else { 0.0 },
            warmup: 0,
            latency,
            dry: std::array::from_fn(|_| vec![0.0; MAX_BLOCK]),
            dry_delay: std::array::from_fn(|_| crate::dsp::Delay::new(latency)),
        }
    }

    fn process(&mut self, channels: &mut [&mut [f32]], master: bool) {
        let target = if master && self.shared.enabled.load(Ordering::Relaxed) {
            1.0
        } else {
            0.0
        };
        for (v, p) in self.values.iter_mut().zip(self.shared.params.iter()) {
            *v = p.load();
        }
        let n = channels[0].len();
        // Fully bypassed: skip the processor to save CPU. Its state goes stale;
        // the fade-in on re-enable covers the warm-up.
        if self.mix == 0.0 && target == 0.0 {
            for (c, ch) in channels.iter_mut().enumerate() {
                self.dry_delay[c].process(ch);
            }
            self.shared.meter.store(0.0);
            self.warmup = self.latency;
            return;
        }
        let crossfade = self.mix != 1.0 || target != 1.0;
        // Keep the dry path delayed by the processor latency even while fully
        // wet, so a later fade-out has aligned audio instead of stale silence.
        for (c, ch) in channels.iter().enumerate() {
            let dry = &mut self.dry[c][..n];
            dry.copy_from_slice(ch);
            self.dry_delay[c].process(dry);
        }
        // The processor also runs while fading so the crossfade has a wet side.
        self.processor.process(channels, &self.values);
        self.shared.meter.store(self.processor.meter());
        if !crossfade {
            return;
        }
        let step = (target - self.mix).signum() / FADE_FRAMES;
        for i in 0..n {
            let m = self.mix;
            for (c, ch) in channels.iter_mut().enumerate() {
                let d = self.dry[c][i];
                ch[i] = d + (ch[i] - d) * m;
            }
            if self.warmup > 0 && target > m {
                self.warmup -= 1;
                continue;
            }
            self.mix = if step > 0.0 {
                (m + step).min(target)
            } else {
                (m + step).max(target)
            };
        }
    }
}

/// A chain as handed to the audio thread. `None` entries in a new chain are
/// filled by moving the matching slot out of the previous chain, so effect
/// state survives reordering without allocating on the audio thread.
struct Chain {
    /// Channel count the processors were built for.
    channels: usize,
    ids: Vec<u64>,
    slots: Vec<Option<Slot>>,
}

/// Real-time half of the engine. Owned by the audio callback.
pub struct Engine {
    chain: Box<Chain>,
    incoming: rtrb::Consumer<Box<Chain>>,
    garbage: rtrb::Producer<Box<Chain>>,
    shared: Arc<EngineShared>,
    planes: [Vec<f32>; MAX_CHANNELS],
}

impl Engine {
    /// Applies a pending chain without audio, for when no stream drives the engine.
    pub fn pump(&mut self) {
        self.apply_pending();
    }

    fn apply_pending(&mut self) {
        // Only take a new chain when the old one can be handed back for
        // deallocation; dropping it here would free memory on the audio thread.
        if self.garbage.slots() == 0 {
            return;
        }
        let Ok(mut next) = self.incoming.pop() else {
            return;
        };
        for i in 0..next.slots.len() {
            if next.slots[i].is_none() {
                let id = next.ids[i];
                if let Some(pos) = self.chain.ids.iter().position(|&x| x == id) {
                    next.slots[i] = self.chain.slots[pos].take();
                }
            }
        }
        std::mem::swap(&mut self.chain, &mut next);
        let _ = self.garbage.push(next);
    }

    /// Processes interleaved audio with `channels` channels in place.
    pub fn process_interleaved(&mut self, buf: &mut [f32], channels: usize) {
        self.apply_pending();
        if buf.is_empty() {
            return;
        }
        // Silence a stream whose format differs from the active chain.
        if channels != self.chain.channels {
            buf.fill(0.0);
            return;
        }
        self.process(buf, channels);
    }

    /// Processes stereo capture in place and returns the active channel count.
    /// Mono output occupies the first half of `buf` and uses the left input.
    pub fn process_stereo_capture(&mut self, buf: &mut [f32]) -> usize {
        self.apply_pending();
        let channels = self.chain.channels;
        let samples = if channels == 1 {
            let frames = buf.len() / 2;
            for i in 0..frames {
                buf[i] = buf[2 * i];
            }
            &mut buf[..frames]
        } else {
            buf
        };
        if !samples.is_empty() {
            self.process(samples, channels);
        }
        channels
    }

    fn process(&mut self, buf: &mut [f32], ch: usize) {
        let master = self.shared.processing_enabled.load(Ordering::Relaxed);
        // A broken capture source or a hosted plugin can emit NaN/Inf. One
        // such sample permanently poisons filter and detector state, so
        // replace it at the boundary and after every slot.
        for s in buf.iter_mut() {
            *s = if s.is_finite() {
                s.clamp(-SAMPLE_LIMIT, SAMPLE_LIMIT)
            } else {
                0.0
            };
        }
        let in_peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        for chunk in buf.chunks_mut(MAX_BLOCK * ch) {
            let n = chunk.len() / ch;
            for (i, frame) in chunk.chunks_exact(ch).enumerate() {
                for (plane, &s) in self.planes.iter_mut().zip(frame) {
                    plane[i] = s;
                }
            }
            let (a, b) = self.planes.split_at_mut(1);
            let mut planes: [&mut [f32]; MAX_CHANNELS] = [&mut a[0][..n], &mut b[0][..n]];
            for slot in self.chain.slots.iter_mut().flatten() {
                slot.process(&mut planes[..ch], master);
                sanitize(&mut planes[..ch]);
                if let Some(tap) = &mut slot.tap
                    && slot.mix > 0.0
                {
                    tap.capture(&slot.dry, &planes[..ch]);
                }
            }
            for (i, frame) in chunk.chunks_exact_mut(ch).enumerate() {
                for (s, plane) in frame.iter_mut().zip(&self.planes) {
                    *s = plane[i];
                }
            }
        }
        let out_peak = buf.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let s = &self.shared;
        s.input_peak.store(s.input_peak.load().max(in_peak));
        s.output_peak.store(s.output_peak.load().max(out_peak));
        s.blocks.fetch_add(1, Ordering::Relaxed);
    }
}

fn sanitize(planes: &mut [&mut [f32]]) {
    for plane in planes {
        for s in plane.iter_mut() {
            *s = if s.is_finite() {
                s.clamp(-SAMPLE_LIMIT, SAMPLE_LIMIT)
            } else {
                0.0
            };
        }
    }
}

/// An effect instance built outside the core, e.g. a hosted plugin.
pub struct External {
    pub processor: Box<dyn Processor>,
    pub params: Vec<ParamDesc>,
    /// Current parameter values reported by the instance (e.g. after restoring
    /// its state), used where the configuration has no value.
    pub values: Vec<f32>,
}

/// Builds [`External`] instances for chain entries the core cannot create itself.
pub type Factory<'a> = dyn FnMut(&EffectConfig) -> Result<External, String> + 'a;

/// Controller-side bookkeeping for one chain slot.
struct SlotInfo {
    analyzer: Option<crate::spectrum::Analyzer>,
    shared: Arc<SlotShared>,
    plugin: Option<crate::config::PluginRef>,
    params: Arc<[ParamDesc]>,
    latency: usize,
    error: Option<String>,
}

/// Non-real-time half of the engine. Builds effects and sends them to [`Engine`].
pub struct Controller {
    sample_rate: f32,
    channels: usize,
    outgoing: rtrb::Producer<Box<Chain>>,
    garbage: rtrb::Consumer<Box<Chain>>,
    slots: Vec<SlotInfo>,
    pub shared: Arc<EngineShared>,
}

/// Creates a connected engine pair for `channels` (1 or 2) at `sample_rate`.
pub fn new(sample_rate: f32, channels: usize) -> (Controller, Engine) {
    assert!((1..=MAX_CHANNELS).contains(&channels));
    let (outgoing, incoming) = rtrb::RingBuffer::new(4);
    let (garbage_tx, garbage) = rtrb::RingBuffer::new(4);
    let shared = Arc::new(EngineShared::default());
    shared.processing_enabled.store(true, Ordering::Relaxed);
    let engine = Engine {
        chain: Box::new(Chain {
            channels,
            ids: Vec::new(),
            slots: Vec::new(),
        }),
        incoming,
        garbage: garbage_tx,
        shared: shared.clone(),
        planes: std::array::from_fn(|_| vec![0.0; MAX_BLOCK]),
    };
    let controller = Controller {
        sample_rate,
        channels,
        outgoing,
        garbage,
        slots: Vec::new(),
        shared,
    };
    (controller, engine)
}

#[derive(Debug, PartialEq)]
pub enum ControlError {
    UnknownEffect(u64),
    UnknownParam(String),
    /// The audio thread has not consumed previous updates yet.
    Busy,
}

impl std::fmt::Display for ControlError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ControlError::UnknownEffect(id) => write!(f, "no effect with id {id}"),
            ControlError::UnknownParam(k) => write!(f, "unknown parameter '{k}'"),
            ControlError::Busy => write!(f, "audio thread is not consuming updates"),
        }
    }
}

impl std::error::Error for ControlError {}

impl Controller {
    /// Frees chains the audio thread has handed back.
    pub fn collect_garbage(&mut self) {
        while self.garbage.pop().is_ok() {}
    }

    /// Replaces the chain. Effects whose id, kind and plugin match an existing
    /// slot keep their processor and internal state. New plugin entries are
    /// created by `factory`; a failed plugin becomes a pass-through slot and
    /// its error is reported by [`Controller::effect_error`].
    pub fn set_chain(
        &mut self,
        chain: &[EffectConfig],
        factory: &mut Factory<'_>,
    ) -> Result<(), ControlError> {
        self.build(chain, self.channels, factory, false)
    }

    /// Replaces the chain and rebuilds plugin processors from their saved
    /// state. Built-in effects with the same id and kind are still reused.
    /// Use this when loading a profile, whose opaque plugin state must win.
    pub fn restore_chain(
        &mut self,
        chain: &[EffectConfig],
        factory: &mut Factory<'_>,
    ) -> Result<(), ControlError> {
        self.build(chain, self.channels, factory, true)
    }

    /// Rebuilds every effect of the chain for `channels` (1 or 2). Plugin
    /// state comes from the configuration, so it has to be saved there first.
    pub fn set_channels(
        &mut self,
        channels: usize,
        chain: &[EffectConfig],
        factory: &mut Factory<'_>,
    ) -> Result<(), ControlError> {
        assert!((1..=MAX_CHANNELS).contains(&channels));
        self.build(chain, channels, factory, false)
    }

    fn build(
        &mut self,
        chain: &[EffectConfig],
        channels: usize,
        factory: &mut Factory<'_>,
        fresh_plugins: bool,
    ) -> Result<(), ControlError> {
        self.collect_garbage();
        if self.outgoing.slots() == 0 {
            return Err(ControlError::Busy);
        }
        let rebuild = channels != self.channels;
        let mut next = Chain {
            channels,
            ids: Vec::with_capacity(chain.len()),
            slots: Vec::with_capacity(chain.len()),
        };
        let mut infos = Vec::with_capacity(chain.len());
        for cfg in chain {
            let existing = self.slots.iter().position(|s| {
                !(rebuild || (fresh_plugins && cfg.kind == EffectKind::Plugin))
                    && s.shared.id == cfg.id
                    && s.shared.kind == cfg.kind
                    && s.plugin == cfg.plugin
            });
            let info = match existing {
                Some(i) => {
                    next.slots.push(None);
                    let old = &mut self.slots[i];
                    SlotInfo {
                        analyzer: old.analyzer.take(),
                        shared: old.shared.clone(),
                        plugin: old.plugin.clone(),
                        params: old.params.clone(),
                        latency: old.latency,
                        error: old.error.clone(),
                    }
                }
                None => {
                    let (processor, params, fallback, error) = if cfg.kind == EffectKind::Plugin {
                        match factory(cfg) {
                            Ok(e) => (e.processor, e.params, e.values, None),
                            Err(e) => (
                                Box::new(crate::effects::Passthrough) as Box<dyn Processor>,
                                Vec::new(),
                                Vec::new(),
                                Some(e),
                            ),
                        }
                    } else {
                        let params: Vec<ParamDesc> =
                            cfg.kind.params().iter().map(ParamDesc::from).collect();
                        let defaults = params.iter().map(|d| d.default).collect();
                        match cfg.kind.create(self.sample_rate, channels, MAX_BLOCK) {
                            Ok(p) => (p, params, defaults, None),
                            // Keep the parameters so the profile still round-trips.
                            Err(e) => (
                                Box::new(crate::effects::Passthrough) as Box<dyn Processor>,
                                params,
                                defaults,
                                Some(e),
                            ),
                        }
                    };
                    let mut params = params;
                    for p in &mut params {
                        p.sanitize();
                    }
                    let values = values_for(cfg, &params, &fallback);
                    let shared = Arc::new(SlotShared {
                        id: cfg.id,
                        kind: cfg.kind,
                        enabled: AtomicBool::new(cfg.enabled),
                        params: values.into_iter().map(AtomicF32::new).collect(),
                        meter: AtomicF32::default(),
                    });
                    let latency = processor.latency();
                    let mut slot = Slot::new(shared.clone(), processor);
                    let analyzer = (cfg.kind == EffectKind::Equalizer).then(|| {
                        let (tap, analyzer) = crate::spectrum::pair();
                        slot.tap = Some(tap);
                        analyzer
                    });
                    next.slots.push(Some(slot));
                    SlotInfo {
                        analyzer,
                        shared,
                        plugin: cfg.plugin.clone(),
                        params: params.into(),
                        latency,
                        error,
                    }
                }
            };
            info.shared.enabled.store(cfg.enabled, Ordering::Relaxed);
            // Older EQ profiles omit bands 6–16. Never inherit them from the last profile.
            let current: Vec<f32> = if cfg.kind == EffectKind::Equalizer {
                Vec::new()
            } else {
                info.shared.params.iter().map(|a| a.load()).collect()
            };
            for (a, v) in info
                .shared
                .params
                .iter()
                .zip(values_for(cfg, &info.params, &current))
            {
                a.store(v);
            }
            next.ids.push(cfg.id);
            infos.push(info);
        }
        self.outgoing
            .push(Box::new(next))
            .map_err(|_| ControlError::Busy)?;
        self.channels = channels;
        self.slots = infos;
        self.shared.latency_frames.store(
            self.slots.iter().map(|s| s.latency).sum::<usize>() as u32,
            Ordering::Relaxed,
        );
        Ok(())
    }

    pub fn spectrum(&mut self, id: u64) -> Vec<[f32; 2]> {
        self.slots
            .iter_mut()
            .find(|s| s.shared.id == id)
            .and_then(|s| s.analyzer.as_mut())
            .map_or_else(Vec::new, |a| a.read(self.channels))
    }

    fn slot(&self, id: u64) -> Result<&SlotInfo, ControlError> {
        self.slots
            .iter()
            .find(|s| s.shared.id == id)
            .ok_or(ControlError::UnknownEffect(id))
    }

    pub fn set_param(&self, id: u64, key: &str, value: f32) -> Result<f32, ControlError> {
        let slot = self.slot(id)?;
        let (i, desc) = slot
            .params
            .iter()
            .enumerate()
            .find(|(_, p)| p.key == key)
            .ok_or_else(|| ControlError::UnknownParam(key.into()))?;
        let v = desc.clamp(value);
        slot.shared.params[i].store(v);
        Ok(v)
    }

    /// Parameter descriptions of an effect.
    pub fn params(&self, id: u64) -> Arc<[ParamDesc]> {
        self.slot(id)
            .map_or_else(|_| Arc::from([]), |s| s.params.clone())
    }

    /// Current parameter values of an effect, parallel to [`Controller::params`].
    pub fn values(&self, id: u64) -> Vec<f32> {
        self.slot(id)
            .map(|s| s.shared.params.iter().map(|a| a.load()).collect())
            .unwrap_or_default()
    }

    /// Why an effect is inactive, e.g. a plugin that failed to load.
    pub fn effect_error(&self, id: u64) -> Option<String> {
        self.slot(id).ok().and_then(|s| s.error.clone())
    }

    pub fn set_enabled(&self, id: u64, enabled: bool) -> Result<(), ControlError> {
        self.slot(id)?
            .shared
            .enabled
            .store(enabled, Ordering::Relaxed);
        Ok(())
    }

    pub fn meter(&self, id: u64) -> f32 {
        self.slot(id).map_or(0.0, |s| s.shared.meter.load())
    }
}

/// Values for `descs` taken from the configuration, else `fallback`, else defaults.
fn values_for(cfg: &EffectConfig, descs: &[ParamDesc], fallback: &[f32]) -> Vec<f32> {
    descs
        .iter()
        .enumerate()
        .map(|(i, d)| {
            let v = cfg
                .params
                .get(&d.key)
                .copied()
                .or_else(|| fallback.get(i).copied())
                .unwrap_or(d.default);
            d.clamp(v)
        })
        .collect()
}

/// Factory for chains without plugins.
pub fn no_plugins(cfg: &EffectConfig) -> Result<External, String> {
    Err(format!(
        "plugin hosting unavailable for '{}'",
        cfg.display_name()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gain_cfg(id: u64, db: f32) -> EffectConfig {
        let mut c = EffectConfig::new(id, EffectKind::Gain);
        c.params.insert("gain".into(), db);
        c
    }

    #[test]
    fn chain_swap_param_and_bypass() {
        let (mut ctl, mut eng) = new(48000.0, 2);
        ctl.set_chain(&[gain_cfg(1, 6.0)], &mut no_plugins).unwrap();
        let mut buf = vec![0.5f32; 2048];
        eng.process_interleaved(&mut buf, 2);
        eng.process_interleaved(&mut buf.clone(), 2);
        let mut buf = vec![0.5f32; 2048];
        eng.process_interleaved(&mut buf, 2);
        assert!((buf[2047] - 0.5 * 1.995).abs() < 0.01);

        // Parameter change is picked up without a chain swap.
        ctl.set_param(1, "gain", 0.0).unwrap();
        let mut buf = vec![0.5f32; 2048];
        eng.process_interleaved(&mut buf, 2);
        assert!((buf[2047] - 0.5).abs() < 1e-3);

        // Disabling crossfades to dry.
        ctl.set_param(1, "gain", -36.0).unwrap();
        ctl.set_enabled(1, false).unwrap();
        let mut buf = vec![0.5f32; 4096];
        eng.process_interleaved(&mut buf, 2);
        assert!((buf[4095] - 0.5).abs() < 1e-6);

        // Unknown targets are rejected.
        assert_eq!(
            ctl.set_enabled(9, true),
            Err(ControlError::UnknownEffect(9))
        );
        assert!(ctl.set_param(1, "nope", 0.0).is_err());
    }

    #[test]
    fn bypassed_slot_skips_processor() {
        use std::sync::atomic::AtomicUsize;
        struct Count(Arc<AtomicUsize>);
        impl Processor for Count {
            fn process(&mut self, _: &mut [&mut [f32]], _: &[f32]) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        let calls = Arc::new(AtomicUsize::new(0));
        let shared = Arc::new(SlotShared {
            id: 1,
            kind: EffectKind::Gain,
            enabled: AtomicBool::new(true),
            params: Box::new([]),
            meter: AtomicF32::default(),
        });
        let mut slot = Slot::new(shared.clone(), Box::new(Count(calls.clone())));
        let mut buf = [0.5f32; 512];
        slot.process(&mut [&mut buf], true);
        assert_eq!(calls.load(Ordering::Relaxed), 1);

        // Master off: one block fades out (480 frames), then the processor stops.
        slot.process(&mut [&mut buf], false);
        slot.process(&mut [&mut buf], false);
        slot.process(&mut [&mut buf], false);
        assert_eq!(calls.load(Ordering::Relaxed), 2);
        assert_eq!(buf, [0.5; 512]);

        // Back on: it runs again.
        slot.process(&mut [&mut buf], true);
        assert_eq!(calls.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn resumed_slot_stays_dry_for_its_latency() {
        // Outputs 1.0 with 100 frames of latency.
        struct Late;
        impl Processor for Late {
            fn process(&mut self, ch: &mut [&mut [f32]], _: &[f32]) {
                ch[0].fill(1.0);
            }
            fn latency(&self) -> usize {
                100
            }
        }
        let shared = Arc::new(SlotShared {
            id: 1,
            kind: EffectKind::Gain,
            enabled: AtomicBool::new(false),
            params: Box::new([]),
            meter: AtomicF32::default(),
        });
        let mut slot = Slot::new(shared.clone(), Box::new(Late));
        let mut buf = [0.5f32; 512];
        slot.process(&mut [&mut buf], true);
        shared.enabled.store(true, Ordering::Relaxed);
        let mut buf = [0.5f32; 1024];
        slot.process(&mut [&mut buf], true);
        // Dry during the warm-up (stale processor output is never heard).
        assert!(buf[..100].iter().all(|&s| s == 0.5));
        // Then the fade-in, fully wet 480 frames later.
        assert!(buf[101] > 0.5 && buf[101] < 0.51);
        assert_eq!(buf[100 + 480], 1.0);
    }

    #[test]
    fn disabling_a_latent_slot_keeps_the_dry_path_aligned() {
        // Outputs 1.0 with 1000 frames of latency; the input is a steady 0.5.
        struct Late;
        impl Processor for Late {
            fn process(&mut self, ch: &mut [&mut [f32]], _: &[f32]) {
                ch[0].fill(1.0);
            }
            fn latency(&self) -> usize {
                1000
            }
        }
        let shared = Arc::new(SlotShared {
            id: 1,
            kind: EffectKind::Gain,
            enabled: AtomicBool::new(true),
            params: Box::new([]),
            meter: AtomicF32::default(),
        });
        let mut slot = Slot::new(shared.clone(), Box::new(Late));
        let mut buf = [0.5f32; 1024];
        slot.process(&mut [&mut buf], true);
        assert_eq!(buf[1023], 1.0);

        // Disabling must fade 1.0 down to the latency-aligned dry 0.5, never
        // into the stale silence the dry delay held before it was primed.
        shared
            .enabled
            .store(false, std::sync::atomic::Ordering::Relaxed);
        let mut out = [0.5f32; 1024];
        slot.process(&mut [&mut out], true);
        assert!(out.iter().all(|&s| s >= 0.5 - 1e-6), "dry path dropped out");
        let mut tail = [0.5f32; 1024];
        slot.process(&mut [&mut tail], true);
        assert!(tail.iter().all(|&s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn non_finite_plugin_parameters_are_sanitized() {
        use crate::config::{PluginFormat, PluginRef};
        use crate::param::ParamDesc;
        struct Pass;
        impl Processor for Pass {
            fn process(&mut self, _: &mut [&mut [f32]], _: &[f32]) {}
        }
        let desc = ParamDesc {
            key: "p".into(),
            name: "P".into(),
            min: f32::NAN,
            max: f32::INFINITY,
            default: f32::NAN,
            unit: String::new(),
            steps: 0,
            log: false,
            choices: Vec::new(),
        };
        let mut factory = |_: &EffectConfig| {
            Ok(External {
                processor: Box::new(Pass),
                params: vec![desc.clone()],
                values: vec![f32::NAN],
            })
        };
        let cfg = EffectConfig::new_plugin(
            1,
            PluginRef {
                format: PluginFormat::Jsfx,
                path: "test.jsfx".into(),
                uid: "uid".into(),
                name: "Test".into(),
                vendor: String::new(),
            },
        );
        let (mut ctl, mut eng) = new(48_000.0, 1);
        ctl.set_chain(&[cfg], &mut factory).unwrap();
        let params = ctl.params(1);
        assert!(
            params
                .iter()
                .all(|p| p.min.is_finite() && p.max.is_finite() && p.default.is_finite())
        );
        assert!(ctl.values(1).iter().all(|v| v.is_finite()));
        eng.process_interleaved(&mut [0.0; 64], 1);
    }

    #[test]
    fn huge_finite_plugin_output_does_not_poison_a_builtin() {
        use crate::config::{PluginFormat, PluginRef};
        struct Huge;
        impl Processor for Huge {
            fn process(&mut self, ch: &mut [&mut [f32]], _: &[f32]) {
                ch[0].fill(f32::MAX);
            }
        }
        let cfg = EffectConfig::new_plugin(
            1,
            PluginRef {
                format: PluginFormat::Jsfx,
                path: "test.jsfx".into(),
                uid: "uid".into(),
                name: "Huge".into(),
                vendor: String::new(),
            },
        );
        let mut factory = |_: &EffectConfig| {
            Ok(External {
                processor: Box::new(Huge),
                params: Vec::new(),
                values: Vec::new(),
            })
        };
        let mut eq = EffectConfig::new(2, EffectKind::Equalizer);
        eq.params.insert("b3_gain".into(), 24.0);
        let (mut ctl, mut eng) = new(48_000.0, 1);
        ctl.set_chain(&[cfg, eq], &mut factory).unwrap();
        eng.process_interleaved(&mut vec![0.5; 512], 1);
        let mut next = vec![0.5f32; 512];
        eng.process_interleaved(&mut next, 1);
        assert!(
            next.iter().all(|s| s.is_finite()) && next[511].abs() > 0.4,
            "the equalizer state was poisoned"
        );
    }

    #[test]
    fn non_finite_input_does_not_poison_a_builtin() {
        let (mut ctl, mut eng) = new(48_000.0, 1);
        ctl.set_chain(
            &[EffectConfig::new(1, EffectKind::Compressor)],
            &mut no_plugins,
        )
        .unwrap();
        let mut buf = vec![0.5f32; 512];
        buf[100] = f32::INFINITY;
        eng.process_interleaved(&mut buf, 1);
        assert!(eng.shared.input_peak.load().is_finite());
        let mut next = vec![0.5f32; 512];
        eng.process_interleaved(&mut next, 1);
        assert!(
            next.iter().all(|s| s.is_finite()),
            "one bad input sample poisoned the compressor"
        );
    }

    #[test]
    fn non_finite_plugin_output_is_sanitized_before_the_next_slot() {
        use crate::config::{PluginFormat, PluginRef};
        struct Poison {
            first: bool,
        }
        impl Processor for Poison {
            fn process(&mut self, ch: &mut [&mut [f32]], _: &[f32]) {
                // Emit one bad block, then a valid signal so recovery is visible.
                if std::mem::take(&mut self.first) {
                    ch[0].fill(f32::INFINITY);
                } else {
                    ch[0].fill(0.5);
                }
            }
        }
        let cfg = EffectConfig::new_plugin(
            1,
            PluginRef {
                format: PluginFormat::Jsfx,
                path: "test.jsfx".into(),
                uid: "uid".into(),
                name: "Poison".into(),
                vendor: String::new(),
            },
        );
        let mut factory = |_: &EffectConfig| {
            Ok(External {
                processor: Box::new(Poison { first: true }),
                params: Vec::new(),
                values: Vec::new(),
            })
        };
        let (mut ctl, mut eng) = new(48_000.0, 1);
        ctl.set_chain(
            &[cfg, EffectConfig::new(2, EffectKind::Compressor)],
            &mut factory,
        )
        .unwrap();
        let mut buf = vec![0.5f32; 512];
        eng.process_interleaved(&mut buf, 1);
        assert!(
            buf.iter().all(|s| s.is_finite()),
            "plugin output reached the next slot"
        );
        let mut next = vec![0.5f32; 512];
        eng.process_interleaved(&mut next, 1);
        assert!(
            next.iter().all(|s| s.is_finite()) && next[0].abs() > 0.0,
            "the compressor stayed poisoned or silent"
        );
    }

    #[test]
    fn restoring_a_chain_recreates_plugins_from_saved_state() {
        use crate::config::{PluginFormat, PluginRef};
        use std::sync::atomic::AtomicUsize;
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
        let cfg = || {
            let mut c = EffectConfig::new_plugin(
                1,
                PluginRef {
                    format: PluginFormat::Jsfx,
                    path: "test.jsfx".into(),
                    uid: "uid".into(),
                    name: "Test".into(),
                    vendor: String::new(),
                },
            );
            c.state = Some("saved".into());
            c
        };
        let mut factory = {
            let (calls, seen) = (calls.clone(), seen.clone());
            move |cfg: &EffectConfig| {
                calls.fetch_add(1, Ordering::Relaxed);
                seen.lock().unwrap().push(cfg.state.clone());
                Ok(External {
                    processor: Box::new(crate::effects::Passthrough),
                    params: Vec::new(),
                    values: Vec::new(),
                })
            }
        };
        let (mut ctl, mut eng) = new(48_000.0, 1);
        ctl.set_chain(&[cfg()], &mut factory).unwrap();
        eng.process_interleaved(&mut [0.0; 64], 1);
        ctl.set_chain(&[cfg()], &mut factory).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            1,
            "an unchanged chain reuses the plugin"
        );
        ctl.restore_chain(&[cfg()], &mut factory).unwrap();
        assert_eq!(
            calls.load(Ordering::Relaxed),
            2,
            "a profile restore rebuilds the plugin"
        );
        assert_eq!(
            seen.lock().unwrap().last().cloned().flatten().as_deref(),
            Some("saved"),
            "the restored state reaches the factory"
        );
        ctl.collect_garbage();
    }

    #[test]
    fn full_analyzer_queue_does_not_change_audio_and_recovers_after_reorder() {
        let (mut ctl, mut eng) = new(48000.0, 1);
        let eq = EffectConfig::new(1, EffectKind::Equalizer);
        let gain = gain_cfg(2, 0.0);
        ctl.set_chain(&[eq.clone(), gain.clone()], &mut no_plugins)
            .unwrap();
        let mut audio = vec![0.125; 8192];
        eng.process_interleaved(&mut audio, 1);
        assert!(audio.iter().all(|&sample| sample == 0.125));
        assert!(ctl.spectrum(1).is_empty());
        ctl.set_chain(&[gain, eq], &mut no_plugins).unwrap();
        eng.process_interleaved(&mut audio[..2048], 1);
        let bins = ctl.spectrum(1);
        assert_eq!(bins.len(), 1024);
        assert!(bins.iter().all(|pair| pair[0] == pair[1]));
        assert!(ctl.spectrum(2).is_empty());
    }

    #[test]
    fn reordering_keeps_processor_instances() {
        let (mut ctl, mut eng) = new(48000.0, 1);
        ctl.set_chain(&[gain_cfg(1, 0.0), gain_cfg(2, 0.0)], &mut no_plugins)
            .unwrap();
        eng.process_interleaved(&mut [0.0; 64], 1);
        ctl.set_chain(&[gain_cfg(2, 0.0), gain_cfg(1, 0.0)], &mut no_plugins)
            .unwrap();
        eng.process_interleaved(&mut [0.0; 64], 1);
        assert!(eng.chain.slots.iter().all(|s| s.is_some()));
        assert_eq!(eng.chain.ids, vec![2, 1]);
        ctl.collect_garbage();
    }

    #[test]
    fn retired_processors_are_dropped_by_the_controller() {
        use crate::config::{PluginFormat, PluginRef};
        use std::sync::atomic::AtomicBool;

        struct TracksDrop(Arc<AtomicBool>);

        impl Processor for TracksDrop {
            fn process(&mut self, _: &mut [&mut [f32]], _: &[f32]) {}
        }

        impl Drop for TracksDrop {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Relaxed);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let plugin = EffectConfig::new_plugin(
            1,
            PluginRef {
                format: PluginFormat::Jsfx,
                path: "test.jsfx".into(),
                uid: String::new(),
                name: "Test".into(),
                vendor: String::new(),
            },
        );
        let (mut controller, mut engine) = new(48_000.0, 1);
        controller
            .set_chain(&[plugin], &mut |_| {
                Ok(External {
                    processor: Box::new(TracksDrop(dropped.clone())),
                    params: Vec::new(),
                    values: Vec::new(),
                })
            })
            .unwrap();
        engine.process_interleaved(&mut [0.0; 64], 1);

        controller.set_chain(&[], &mut no_plugins).unwrap();
        engine.process_interleaved(&mut [0.0; 64], 1);
        assert!(!dropped.load(Ordering::Relaxed));

        controller.collect_garbage();
        assert!(dropped.load(Ordering::Relaxed));
    }

    #[test]
    fn channel_switch_rebuilds_chain() {
        let (mut ctl, mut eng) = new(48000.0, 1);
        ctl.set_chain(&[gain_cfg(1, 6.0)], &mut no_plugins).unwrap();
        eng.process_interleaved(&mut [0.0; 64], 1);
        ctl.set_param(1, "gain", 0.0).unwrap();
        ctl.set_channels(2, &[gain_cfg(1, 6.0)], &mut no_plugins)
            .unwrap();
        // Audio in the old format is muted until the stream is recreated.
        let mut buf = [0.5f32; 64];
        eng.process_interleaved(&mut buf, 1);
        assert_eq!(buf, [0.0; 64]);
        assert_eq!(eng.chain.channels, 2);
        // A fresh processor was built and both channels are processed.
        let mut buf = [0.5f32; 128];
        eng.process_interleaved(&mut buf, 2);
        assert!((buf[126] - 0.5 * 1.995).abs() < 0.01);
        assert!((buf[127] - 0.5 * 1.995).abs() < 0.01);
        ctl.collect_garbage();
    }

    #[test]
    fn stereo_capture_processes_with_the_new_chain_format() {
        let (mut ctl, mut eng) = new(48000.0, 2);
        let chain = [gain_cfg(1, 6.0)];
        for channels in [1, 2] {
            ctl.set_channels(channels, &chain, &mut no_plugins).unwrap();
            let mut buf = [0.5, -0.25, 0.25, -0.125];
            let active = eng.process_stereo_capture(&mut buf);
            assert_eq!(active, channels);
            let expected: &[f32] = if channels == 1 {
                &[0.5, 0.25]
            } else {
                &[0.5, -0.25, 0.25, -0.125]
            };
            for (&actual, &input) in buf[..2 * active].iter().zip(expected) {
                assert!((actual - input * 1.995).abs() < 0.001);
            }
        }
    }
}
