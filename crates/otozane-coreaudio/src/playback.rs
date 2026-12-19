//! Clock matching and continuity for the virtual microphone.

use super::{RATE, Resampler, STEREO};

const TRANSITION_FRAMES: usize = 128;
/// Extra queue headroom (8 ms at 48 kHz) to absorb Core Audio callback jitter
/// and 44.1 <-> 48 kHz / 256 <-> 512 buffer-size beat troughs.
const JITTER_HEADROOM: usize = 384;
const STALE_MARGIN: usize = 512;
const FILL_SMOOTH_SECONDS: f64 = 2.0;
const CORRECTION_PER_FRAME: f64 = 0.000_001;
const MAX_CORRECTION: f64 = 0.001;

pub(super) struct OutputRing {
    samples: rtrb::Consumer<f32>,
    capturing: bool,
    generation: u64,
}

impl OutputRing {
    pub(super) fn new(samples: rtrb::Consumer<f32>) -> Self {
        Self {
            samples,
            capturing: false,
            generation: 0,
        }
    }

    pub(super) fn set_capturing(&mut self, capturing: bool) {
        self.capturing = capturing;
        if !capturing {
            self.discard();
        }
    }

    pub(super) fn discard(&mut self) {
        let available = self.available();
        self.skip(available);
        self.generation = self.generation.wrapping_add(1);
    }

    fn available(&self) -> usize {
        self.samples.slots() / STEREO
    }

    fn skip(&mut self, frames: usize) {
        if let Ok(chunk) = self.samples.read_chunk(frames * STEREO) {
            chunk.commit_all();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Buffering {
    Priming,
    Playing,
    Recovering,
}

pub(super) struct Playback {
    generation: u64,
    buffering: Buffering,
    mean_fill: Option<f64>,
    resampler: Resampler,
    last: [f32; STEREO],
    anchor: [f32; STEREO],
    fade_left: usize,
}

impl Playback {
    pub(super) fn new() -> Self {
        Self {
            generation: 0,
            buffering: Buffering::Priming,
            mean_fill: None,
            resampler: Resampler::new(RATE, RATE),
            last: [0.0; STEREO],
            anchor: [0.0; STEREO],
            fade_left: 0,
        }
    }

    fn start_transition(&mut self) {
        self.anchor = self.last;
        self.fade_left = TRANSITION_FRAMES;
    }

    fn reprime(&mut self, buffering: Buffering) {
        self.buffering = buffering;
        self.resampler = Resampler::new(RATE, RATE);
        self.mean_fill = None;
        self.start_transition();
    }

    fn write(&mut self, out: &mut [f32; STEREO], next: [f32; STEREO]) {
        self.last = next;
        if self.fade_left != 0 {
            self.fade_left -= 1;
            let gain = 1.0 - self.fade_left as f32 / TRANSITION_FRAMES as f32;
            self.last =
                std::array::from_fn(|ch| self.anchor[ch] + (next[ch] - self.anchor[ch]) * gain);
        }
        *out = self.last;
    }

    pub(super) fn gap(&mut self, out: &mut [f32]) -> usize {
        if self.buffering == Buffering::Playing {
            self.reprime(Buffering::Recovering);
        }
        let fade_samples = out.len().min(self.fade_left * STEREO);
        let (fade, silence) = out.split_at_mut(fade_samples);
        for frame in fade.as_chunks_mut::<STEREO>().0 {
            self.write(frame, [0.0; STEREO]);
        }
        silence.fill(0.0);
        if self.buffering == Buffering::Recovering {
            out.len() / STEREO
        } else {
            0
        }
    }

    /// Returns missed, stale, and remaining ring frames.
    pub(super) fn render(
        &mut self,
        ring: &mut OutputRing,
        out: &mut [f32],
        capture_quantum: usize,
    ) -> (usize, usize, usize) {
        if self.generation != ring.generation {
            self.generation = ring.generation;
            if !ring.capturing {
                self.last = [0.0; STEREO];
            }
            self.reprime(Buffering::Priming);
        }
        if !ring.capturing {
            out.fill(0.0);
            return (0, 0, 0);
        }
        // Wait until the capture callback has published its first quantum so
        // playback never primes with a near-zero target fill on startup.
        if capture_quantum == 0 {
            return (self.gap(out), 0, ring.available());
        }

        let frames = out.len() / STEREO;
        let capacity = ring.samples.buffer().capacity() / STEREO;
        let quantum = capture_quantum.max(frames);
        let target_fill = (quantum + JITTER_HEADROOM).min(capacity.saturating_sub(frames));
        let keep = frames.min(capacity) + target_fill;
        let mut available = ring.available();
        let mut skipped = 0;
        if available > keep + quantum + STALE_MARGIN {
            skipped = available - keep;
            ring.skip(skipped);
            available = keep;
            // Preserve the learned clock ratio across transient scheduler spikes.
            let step = self.resampler.step;
            self.resampler = Resampler::new(RATE, RATE);
            self.resampler.step = step;
            let bias = (step - 1.0) / CORRECTION_PER_FRAME;
            self.mean_fill = Some(target_fill as f64 + bias);
            self.start_transition();
        }
        if self.buffering != Buffering::Playing {
            if available < keep {
                return (self.gap(out), skipped, available);
            }
            self.buffering = Buffering::Playing;
            self.start_transition();
        }

        // Average out the queue's callback-to-callback swings before adjusting the clock ratio.
        let mean = self.mean_fill.get_or_insert(target_fill as f64);
        let weight = (frames as f64 / (f64::from(RATE) * FILL_SMOOTH_SECONDS)).min(1.0);
        *mean += weight * (available as f64 - frames as f64 - *mean);
        let correction = (*mean - target_fill as f64) * CORRECTION_PER_FRAME;
        self.resampler.step = 1.0 + correction.clamp(-MAX_CORRECTION, MAX_CORRECTION);

        // Stereo-aligned writes and reads keep every frame contiguous across ring wrap.
        let chunk = ring.samples.read_chunk(available * STEREO).unwrap();
        let (first, second) = chunk.as_slices();
        let mut input = first
            .as_chunks::<STEREO>()
            .0
            .iter()
            .chain(second.as_chunks::<STEREO>().0);
        let mut consumed = 0;
        let mut rendered = 0;
        for frame in out.as_chunks_mut::<STEREO>().0 {
            let Some(next) = self.resampler.next(|| {
                let frame = *input.next()?;
                consumed += 1;
                Some(frame)
            }) else {
                break;
            };
            self.write(frame, next);
            rendered += 1;
        }
        chunk.commit(consumed * STEREO);
        let missing = if rendered < frames {
            self.gap(&mut out[rendered * STEREO..])
        } else {
            0
        };
        (missing, skipped, ring.available())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use otozane_core::backend::push_stereo;

    const PLAY: usize = 512;
    const CAPTURE: usize = 557;
    const SIGNAL: [f32; STEREO] = [0.3, -0.6];
    const OTHER_SIGNAL: [f32; STEREO] = [-0.5, 0.25];

    fn setup() -> (rtrb::Producer<f32>, OutputRing, Playback) {
        let (tx, rx) = rtrb::RingBuffer::new(super::super::RING_FRAMES * STEREO);
        let mut ring = OutputRing::new(rx);
        ring.set_capturing(true);
        (tx, ring, Playback::new())
    }

    #[test]
    fn tracks_both_clock_directions_with_44_1k_capture() {
        for ppm in [-50, 50] {
            let (mut tx, mut ring, mut playback) = setup();
            let input = SIGNAL.repeat(CAPTURE + 1);
            let mut out = [0.0; PLAY * STEREO];
            let mut capture = 0_i64;
            let mut quantum = 0;
            let mut peak_fill = 0;
            let mut correction = 0.0;
            let mut measurements = 0;
            let end = 120 * i64::from(RATE) / PLAY as i64;
            for play in 1..=end {
                while capture * i64::from(RATE) * 1_000_000 <= play * 44_100 * (1_000_000 + ppm) {
                    let frames_at = |n| n * PLAY as i64 * i64::from(RATE) / 44_100;
                    quantum = (frames_at(capture + 1) - frames_at(capture)) as usize;
                    assert_eq!(
                        push_stereo(&mut tx, &input[..quantum * STEREO], STEREO),
                        quantum
                    );
                    capture += 1;
                }
                let (missing, skipped, fill) = playback.render(&mut ring, &mut out, quantum);
                assert_eq!((missing, skipped), (0, 0), "{ppm} ppm, callback {play}");
                peak_fill = peak_fill.max(fill);
                if play > end / 2 {
                    assert_eq!(&out[..STEREO], &SIGNAL);
                    correction += (playback.resampler.step - 1.0) * 1_000_000.0;
                    measurements += 1;
                }
            }
            let average_ppm = correction / f64::from(measurements);
            assert!(
                (average_ppm - ppm as f64).abs() < 15.0,
                "{ppm} ppm: {average_ppm}"
            );
            assert!(
                peak_fill <= 2 * (CAPTURE + 1) + JITTER_HEADROOM + PLAY / 2,
                "{ppm} ppm: {peak_fill}"
            );
        }
    }

    #[test]
    fn waits_for_capture_quantum_before_starting_playback() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [1.0; PLAY * STEREO];
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + 64), STEREO);
        assert_eq!(playback.render(&mut ring, &mut out, 0), (0, 0, PLAY + 64));
        assert!(out.iter().all(|&s| s == 0.0));

        // Once the real capture quantum arrives, playback still waits for full headroom.
        assert_eq!(
            playback.render(&mut ring, &mut out, CAPTURE),
            (0, 0, PLAY + 64)
        );
        assert!(out.iter().all(|&s| s == 0.0));
        push_stereo(&mut tx, &SIGNAL.repeat(CAPTURE + JITTER_HEADROOM), STEREO);
        assert_eq!(playback.render(&mut ring, &mut out, CAPTURE).0, 0);
        assert_eq!(&out[out.len() - STEREO..], &SIGNAL);
    }

    #[test]
    fn absorbs_44_1k_capture_jitter_at_512_and_256_output_buffers() {
        for (play_frames, jitter_ms) in [(512usize, 3.0f64), (256usize, 2.5f64)] {
            let mut seed = 0x9e37_79b9u64;
            let mut next_jitter_s = || {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let u = ((seed >> 33) as f64) / ((1u64 << 31) as f64) * 2.0 - 1.0;
                u * jitter_ms * 1e-3
            };
            let cap_period = 512.0 / 44_098.17;
            let play_period = play_frames as f64 / f64::from(RATE);
            let mut events = Vec::new();
            let mut i = 0u64;
            while (i as f64) * cap_period < 30.0 {
                events.push(((i as f64 * cap_period + next_jitter_s()).max(0.0), true));
                i += 1;
            }
            let mut k = 0u64;
            while (k as f64) * play_period < 30.0 {
                events.push(((k as f64 * play_period + next_jitter_s()).max(0.0), false));
                k += 1;
            }
            events.sort_by(|a, b| a.0.total_cmp(&b.0));

            let (mut tx, mut ring, mut playback) = setup();
            let input = SIGNAL.repeat(CAPTURE + 2);
            let mut out = vec![0.0; play_frames * STEREO];
            let mut cap_pos = 1.0f64;
            let cap_step = 44_100.0 / f64::from(RATE);
            let mut cap_q = 0usize;
            for (_, is_capture) in events {
                if is_capture {
                    let mut produced = 0usize;
                    let mut left_in = 512usize;
                    loop {
                        let need = cap_pos.floor() as usize;
                        if left_in < need {
                            break;
                        }
                        left_in -= need;
                        cap_pos -= need as f64;
                        produced += 1;
                        cap_pos += cap_step;
                    }
                    cap_q = produced;
                    assert_eq!(
                        push_stereo(&mut tx, &input[..produced * STEREO], STEREO),
                        produced
                    );
                } else {
                    let (missing, skipped, _) = playback.render(&mut ring, &mut out, cap_q);
                    assert_eq!(
                        (missing, skipped),
                        (0, 0),
                        "play_frames={play_frames}, jitter=±{jitter_ms}ms"
                    );
                }
            }
        }
    }

    #[test]
    fn starvation_fades_to_silence_and_waits_for_headroom() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [0.0; PLAY * STEREO];
        let target = CAPTURE + JITTER_HEADROOM;
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + target), STEREO);
        assert_eq!(playback.render(&mut ring, &mut out, CAPTURE).0, 0);
        assert_eq!(playback.render(&mut ring, &mut out, CAPTURE).0, 0);
        push_stereo(&mut tx, &SIGNAL.repeat(2 * PLAY - target - 8), STEREO);
        let (missing, _, left) = playback.render(&mut ring, &mut out, CAPTURE);
        assert!((1..TRANSITION_FRAMES).contains(&missing));
        assert_eq!(left, 0);
        assert_smooth(&out, SIGNAL, 0.01);
        let tail = [out[out.len() - STEREO], out[out.len() - 1]];
        assert!(tail[0] > 0.0 && tail[0] < SIGNAL[0]);

        push_stereo(&mut tx, &SIGNAL.repeat(CAPTURE), STEREO);
        assert_eq!(
            playback.render(&mut ring, &mut out, CAPTURE),
            (PLAY, 0, CAPTURE)
        );
        assert_smooth(&out, tail, 0.01);
        assert!(out[TRANSITION_FRAMES * STEREO..].iter().all(|&s| s == 0.0));
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + JITTER_HEADROOM), STEREO);
        assert_eq!(playback.render(&mut ring, &mut out, CAPTURE).0, 0);
        assert_smooth(&out, [0.0; STEREO], 0.01);
        assert_eq!(&out[out.len() - STEREO..], &SIGNAL);
    }

    #[test]
    fn stale_trim_blends_to_recent_audio() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [0.0; PLAY * STEREO];
        let target = CAPTURE + JITTER_HEADROOM;
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + target), STEREO);
        playback.render(&mut ring, &mut out, CAPTURE);
        push_stereo(&mut tx, &OTHER_SIGNAL.repeat(5 * PLAY), STEREO);
        let (missing, skipped, fill) = playback.render(&mut ring, &mut out, CAPTURE);
        assert_eq!((missing, skipped, fill), (0, 4 * PLAY, target));
        assert_smooth(&out, SIGNAL, 0.015);
        assert_eq!(&out[out.len() - STEREO..], &OTHER_SIGNAL);
    }

    #[test]
    fn stale_trim_preserves_learned_clock_ratio() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [0.0; PLAY * STEREO];
        let target = CAPTURE + JITTER_HEADROOM;
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + target), STEREO);
        playback.render(&mut ring, &mut out, CAPTURE);

        // Simulate a faster capture clock until the controller learns a non-nominal step.
        let faster = PLAY + 1;
        for _ in 0..200 {
            push_stereo(&mut tx, &SIGNAL.repeat(faster), STEREO);
            playback.render(&mut ring, &mut out, CAPTURE);
        }
        let learned = playback.resampler.step;
        assert!(
            learned > 1.00005,
            "expected controller to learn clock drift, got {learned}"
        );

        // Trigger a stale trim and verify the learned step survives the same render call.
        push_stereo(&mut tx, &OTHER_SIGNAL.repeat(5 * PLAY), STEREO);
        let (missing, skipped, _) = playback.render(&mut ring, &mut out, CAPTURE);
        assert_eq!(missing, 0);
        assert!(skipped > 0);
        assert!(
            (playback.resampler.step - learned).abs() < 1e-5,
            "step collapsed after trim: learned={learned}, after={}",
            playback.resampler.step
        );
    }

    #[test]
    fn stopped_capture_clears_audio_and_restarts_with_fresh_headroom() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [0.0; PLAY * STEREO];
        let target = CAPTURE + JITTER_HEADROOM;
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + target), STEREO);
        playback.render(&mut ring, &mut out, CAPTURE);
        ring.set_capturing(false);
        assert_eq!(ring.available(), 0);
        assert_eq!(playback.render(&mut ring, &mut out, CAPTURE), (0, 0, 0));
        assert!(out.iter().all(|&s| s == 0.0));

        ring.set_capturing(true);
        push_stereo(&mut tx, &OTHER_SIGNAL.repeat(CAPTURE), STEREO);
        assert_eq!(
            playback.render(&mut ring, &mut out, CAPTURE),
            (0, 0, CAPTURE)
        );
        assert!(out.iter().all(|&s| s == 0.0));
        push_stereo(
            &mut tx,
            &OTHER_SIGNAL.repeat(PLAY + JITTER_HEADROOM),
            STEREO,
        );
        playback.render(&mut ring, &mut out, CAPTURE);
        assert_smooth(&out, [0.0; STEREO], 0.01);
        assert_eq!(&out[out.len() - STEREO..], &OTHER_SIGNAL);
    }

    #[test]
    fn replacing_the_output_clears_the_queue_and_primes_again() {
        let (mut tx, mut ring, mut playback) = setup();
        let mut out = [0.0; PLAY * STEREO];
        let target = CAPTURE + JITTER_HEADROOM;
        push_stereo(&mut tx, &SIGNAL.repeat(PLAY + target), STEREO);
        playback.render(&mut ring, &mut out, CAPTURE);
        ring.discard();
        let mut playback = Playback::new();
        push_stereo(&mut tx, &OTHER_SIGNAL.repeat(CAPTURE), STEREO);
        assert_eq!(
            playback.render(&mut ring, &mut out, CAPTURE),
            (0, 0, CAPTURE)
        );
        assert!(out.iter().all(|&s| s == 0.0));
        push_stereo(
            &mut tx,
            &OTHER_SIGNAL.repeat(PLAY + JITTER_HEADROOM),
            STEREO,
        );
        playback.render(&mut ring, &mut out, CAPTURE);
        assert_smooth(&out, [0.0; STEREO], 0.01);
        assert_eq!(&out[out.len() - STEREO..], &OTHER_SIGNAL);
    }

    fn assert_smooth(out: &[f32], mut previous: [f32; STEREO], limit: f32) {
        for frame in out.as_chunks::<STEREO>().0 {
            for ch in 0..STEREO {
                assert!(
                    (frame[ch] - previous[ch]).abs() < limit,
                    "{previous:?} -> {frame:?}"
                );
                previous[ch] = frame[ch];
            }
        }
    }
}
