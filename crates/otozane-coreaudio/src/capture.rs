//! Band-limited sample-rate conversion for the physical input stream.

use std::f64::consts::PI;

use super::STEREO;

const TAPS: usize = 64;
const PHASES: usize = 128;

type Frame = [f32; STEREO];

pub(super) struct CaptureResampler {
    step: f64,
    position: f64,
    kernels: Vec<[f32; TAPS]>,
    history: [Frame; 2 * TAPS],
    newest: usize,
}

impl CaptureResampler {
    pub(super) fn new(from: u32, to: u32) -> Self {
        let step = f64::from(from) / f64::from(to);
        let mut kernels = Vec::new();
        if from != to {
            // Leave room for the filter transition below the lower Nyquist limit.
            let cutoff = 0.94 / step.max(1.0);
            kernels.reserve_exact(PHASES + 1);
            for phase in 0..=PHASES {
                let center = TAPS as f64 / 2.0 - phase as f64 / PHASES as f64;
                let kernel: [f64; TAPS] = std::array::from_fn(|tap| {
                    let offset = tap as f64 - center;
                    let angle = PI * cutoff * offset;
                    let sinc = if angle == 0.0 {
                        1.0
                    } else {
                        angle.sin() / angle
                    };
                    let window_angle = 2.0 * PI * offset / TAPS as f64;
                    let window =
                        0.42 + 0.5 * window_angle.cos() + 0.08 * (2.0 * window_angle).cos();
                    sinc * window
                });
                let sum: f64 = kernel.iter().sum();
                kernels.push(kernel.map(|weight| (weight / sum) as f32));
            }
        }
        Self {
            step,
            position: 1.0,
            kernels,
            history: [[0.0; STEREO]; 2 * TAPS],
            newest: 0,
        }
    }

    pub(super) fn next(&mut self, mut pull: impl FnMut() -> Option<Frame>) -> Option<Frame> {
        if self.kernels.is_empty() {
            return pull();
        }
        while self.position >= 1.0 {
            let frame = pull()?;
            self.newest = (self.newest + TAPS - 1) % TAPS;
            // Duplicate the history so the convolution reads a contiguous slice at wraparound.
            self.history[self.newest] = frame;
            self.history[self.newest + TAPS] = frame;
            self.position -= 1.0;
        }

        let phase = self.position * PHASES as f64;
        let index = phase as usize;
        let blend = (phase - index as f64) as f32;
        let mut out = [0.0; STEREO];
        for ((frame, &a), &b) in self.history[self.newest..self.newest + TAPS]
            .iter()
            .zip(&self.kernels[index])
            .zip(&self.kernels[index + 1])
        {
            let weight = a + (b - a) * blend;
            out[0] += frame[0] * weight;
            out[1] += frame[1] * weight;
        }
        self.position += self.step;
        Some(out)
    }
}
