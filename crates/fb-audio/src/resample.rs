//! Streaming windowed-sinc resampler for interleaved `f32` frames.

use std::f64::consts::PI;

/// Zero crossings on each side of the kernel at unity ratio.
const HALF_WIDTH: usize = 16;
/// Kernel phases stored between two input frames.
const PHASES: usize = 256;

/// Converts between two fixed sample rates. State carries over between calls,
/// so feeding a signal in pieces gives the same result as feeding it at once.
pub(crate) struct Resampler {
    from: u32,
    to: u32,
    channels: usize,
    half: usize,
    /// `(PHASES + 1) * 2 * half` coefficients.
    kernel: Vec<f32>,
    /// Input frames not yet fully used, starting with `half` frames of history.
    input: Vec<f32>,
    /// Position of the next output frame: `frame + numerator / to`.
    frame: usize,
    numerator: u32,
}

impl Resampler {
    pub(crate) fn new(from: u32, to: u32, channels: usize) -> Self {
        // Downsampling needs a lower cutoff, hence a wider kernel.
        let cutoff = (f64::from(to) / f64::from(from)).min(1.0) * 0.97;
        let half = (HALF_WIDTH as f64 / cutoff).ceil() as usize;
        let mut kernel = Vec::new();
        if from != to {
            for phase in 0..=PHASES {
                let offset = phase as f64 / PHASES as f64;
                let row: Vec<f64> = (0..2 * half)
                    .map(|tap| {
                        let x = tap as f64 - (half as f64 - 1.0) - offset;
                        windowed_sinc(x, cutoff, half as f64)
                    })
                    .collect();
                let sum: f64 = row.iter().sum();
                kernel.extend(row.iter().map(|value| (value / sum) as f32));
            }
        }
        let mut resampler = Self {
            from,
            to,
            channels,
            half,
            kernel,
            input: Vec::new(),
            frame: 0,
            numerator: 0,
        };
        resampler.reset();
        resampler
    }

    pub(crate) fn rates(&self) -> (u32, u32) {
        (self.from, self.to)
    }

    pub(crate) fn reset(&mut self) {
        self.input.clear();
        self.input.resize((self.half - 1) * self.channels, 0.0);
        self.frame = self.half - 1;
        self.numerator = 0;
    }

    /// Appends the output for `frames` to `out`.
    pub(crate) fn push(&mut self, frames: &[f32], out: &mut Vec<f32>) {
        if self.from == self.to {
            out.extend_from_slice(frames);
            return;
        }
        self.input.extend_from_slice(frames);
        let taps = 2 * self.half;
        let available = self.input.len() / self.channels;
        while self.frame + self.half < available {
            let phase = f64::from(self.numerator) / f64::from(self.to) * PHASES as f64;
            let row = (phase as usize).min(PHASES - 1);
            let blend = (phase - row as f64) as f32;
            let near = &self.kernel[row * taps..(row + 1) * taps];
            let far = &self.kernel[(row + 1) * taps..(row + 2) * taps];
            let first = (self.frame + 1 - self.half) * self.channels;
            let window = &self.input[first..first + taps * self.channels];
            for channel in 0..self.channels {
                let mut sum = 0.0;
                for ((near, far), frame) in
                    near.iter().zip(far).zip(window.chunks_exact(self.channels))
                {
                    sum += frame[channel] * (near + (far - near) * blend);
                }
                out.push(sum);
            }
            let next = u64::from(self.numerator) + u64::from(self.from);
            self.frame += (next / u64::from(self.to)) as usize;
            self.numerator = (next % u64::from(self.to)) as u32;
        }
        // Keep only the history the next output frame can still reach.
        let used = (self.frame + 1).saturating_sub(self.half).min(available);
        self.input.drain(..used * self.channels);
        self.frame -= used;
    }

    /// Emits the tail held back by the kernel and starts over.
    pub(crate) fn flush(&mut self, out: &mut Vec<f32>) {
        if self.from != self.to {
            self.push(&vec![0.0; self.half * self.channels], out);
        }
        self.reset();
    }
}

fn windowed_sinc(x: f64, cutoff: f64, half: f64) -> f64 {
    if x.abs() >= half {
        return 0.0;
    }
    let sinc = if x == 0.0 {
        cutoff
    } else {
        (PI * x * cutoff).sin() / (PI * x)
    };
    let w = (x / half + 1.0) * PI;
    // Blackman window.
    sinc * (0.42 - 0.5 * w.cos() + 0.08 * (2.0 * w).cos())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(rate: u32, frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (2.0 * PI * 1_000.0 * i as f64 / f64::from(rate)).sin() as f32)
            .collect()
    }

    fn convert(from: u32, to: u32, chunk: usize) -> Vec<f32> {
        let mut out = Vec::new();
        let mut resampler = Resampler::new(from, to, 1);
        for chunk in sine(from, from as usize / 2).chunks(chunk) {
            resampler.push(chunk, &mut out);
        }
        resampler.flush(&mut out);
        out
    }

    #[test]
    fn resampled_sine_matches_the_ideal_signal() {
        for (from, to) in [(44_100, 48_000), (96_000, 44_100), (22_050, 48_000)] {
            let out = convert(from, to, 700);
            let expected = sine(to, to as usize / 2);
            assert!(out.len().abs_diff(expected.len()) <= 2, "{from}->{to}");
            let edge = 200;
            for i in edge..expected.len() - edge {
                assert!(
                    (out[i] - expected[i]).abs() < 2e-3,
                    "{from}->{to} at {i}: {} vs {}",
                    out[i],
                    expected[i]
                );
            }
        }
    }

    #[test]
    fn chunking_does_not_change_the_output() {
        assert_eq!(convert(44_100, 48_000, 1), convert(44_100, 48_000, 5_000));
        assert_eq!(convert(48_000, 48_000, 333).len(), 24_000);
    }
}
