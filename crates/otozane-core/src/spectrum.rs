//! Best-effort EQ metering. Only the producer runs in the audio callback.
use rustfft::{Fft, FftPlanner, num_complex::Complex32};
use std::sync::Arc;

const N: usize = 2048;
type Frame = [f32; 4]; // dry L/R, wet L/R

pub(crate) struct Tap(rtrb::Producer<Frame>);

pub(crate) struct Analyzer {
    input: rtrb::Consumer<Frame>,
    history: Vec<Frame>,
    fft: Arc<dyn Fft<f32>>,
    last: Option<std::time::Instant>,
}

pub(crate) fn pair() -> (Tap, Analyzer) {
    let (tx, input) = rtrb::RingBuffer::new(N * 2);
    (
        Tap(tx),
        Analyzer {
            input,
            history: vec![[0.0; 4]; N],
            fft: FftPlanner::new().plan_fft_forward(N),
            last: None,
        },
    )
}

impl Tap {
    pub fn capture(&mut self, dry: &[Vec<f32>; 2], wet: &[&mut [f32]]) {
        let right = wet.len() - 1;
        for i in 0..wet[0].len().min(self.0.slots()) {
            let _ = self
                .0
                .push([dry[0][i], dry[right][i], wet[0][i], wet[right][i]]);
        }
    }
}

impl Analyzer {
    pub fn read(&mut self, channels: usize) -> Vec<[f32; 2]> {
        let available = self.input.slots();
        // Discard stale audio when reopening a card or recovering from a full queue.
        let paused = self
            .last
            .replace(std::time::Instant::now())
            .is_none_or(|t| t.elapsed().as_millis() > 200);
        if paused || available == 2 * N || available == 0 {
            self.input.read_chunk(available).unwrap().commit_all();
            self.history.fill([0.0; 4]);
            return Vec::new();
        }
        let count = available.min(N);
        self.input
            .read_chunk(available - count)
            .unwrap()
            .commit_all();
        self.history.rotate_left(count);
        self.input
            .pop_entire_slice(&mut self.history[N - count..])
            .unwrap();
        let mut bins = vec![[0.0f32; 2]; N / 2];
        let mut buf = vec![Complex32::default(); N];
        for side in 0..2 {
            for ch in 0..channels {
                for (i, (v, frame)) in buf.iter_mut().zip(&self.history).enumerate() {
                    let window = 0.5 - 0.5 * (std::f32::consts::TAU * i as f32 / N as f32).cos();
                    *v = Complex32::new(frame[side * 2 + ch] * window, 0.0);
                }
                self.fft.process(&mut buf);
                for (bin, value) in bins.iter_mut().zip(&buf) {
                    bin[side] = bin[side].max(value.norm());
                }
            }
        }
        for value in bins.iter_mut().flatten() {
            *value = crate::dsp::lin_to_db(*value * (4.0 / N as f32)).clamp(-100.0, 100.0);
        }
        bins
    }
}
