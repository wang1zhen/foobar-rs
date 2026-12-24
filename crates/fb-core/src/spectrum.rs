//! Frequency bands of the sound being played, for display only.

use std::f32::consts::{PI, TAU};

const LOWEST_HZ: f32 = 40.0;
const HIGHEST_HZ: f32 = 16_000.0;
/// Level shown as an empty bar.
const FLOOR_DB: f32 = -72.0;

/// Levels from 0 to 1 of `bands` logarithmically spaced frequency bands.
///
/// Uses the newest power-of-two number of `samples`. A full-scale sine shows
/// as 1 in its band.
pub fn spectrum(samples: &[f32], rate: u32, bands: usize) -> Vec<f32> {
    let size = match samples.len() {
        0 | 1 => return vec![0.0; bands],
        len => 1 << len.ilog2(),
    };
    let newest = &samples[samples.len() - size..];
    let mut re: Vec<f32> = newest
        .iter()
        .enumerate()
        .map(|(n, sample)| {
            // Hann window: keeps a tone from leaking into every band.
            let window = 0.5 - 0.5 * (TAU * n as f32 / size as f32).cos();
            if sample.is_finite() {
                sample * window
            } else {
                0.0
            }
        })
        .collect();
    let mut im = vec![0.0; size];
    fft(&mut re, &mut im);

    // 2 for the mirrored half, 2 for the average of the window.
    let scale = 4.0 / size as f32;
    let magnitude: Vec<f32> = re[..size / 2]
        .iter()
        .zip(&im[..size / 2])
        .map(|(re, im)| re.hypot(*im) * scale)
        .collect();
    let bin = |hz: f32| hz * size as f32 / rate.max(1) as f32;
    let edge = |band: usize| {
        let ratio = band as f32 / bands as f32;
        bin(LOWEST_HZ * (HIGHEST_HZ / LOWEST_HZ).powf(ratio))
    };
    (0..bands)
        .map(|band| {
            let from = edge(band).round() as usize;
            let to = (edge(band + 1).round() as usize).max(from + 1);
            let peak = magnitude
                .iter()
                .take(to)
                .skip(from)
                .fold(0.0f32, |peak, value| peak.max(*value));
            let level = 20.0 * peak.max(1e-9).log10();
            (1.0 - level / FLOOR_DB).clamp(0.0, 1.0)
        })
        .collect()
}

/// In-place radix-2 FFT; the length must be a power of two.
fn fft(re: &mut [f32], im: &mut [f32]) {
    let size = re.len();
    let bits = size.ilog2();
    for index in 0..size {
        let mirrored = index.reverse_bits() >> (usize::BITS - bits);
        if index < mirrored {
            re.swap(index, mirrored);
            im.swap(index, mirrored);
        }
    }
    let mut half = 1;
    while half < size {
        for step in 0..half {
            let (sin, cos) = (-PI * step as f32 / half as f32).sin_cos();
            for a in (step..size).step_by(half * 2) {
                let b = a + half;
                let (x, y) = (re[b] * cos - im[b] * sin, re[b] * sin + im[b] * cos);
                (re[b], im[b]) = (re[a] - x, im[a] - y);
                (re[a], im[a]) = (re[a] + x, im[a] + y);
            }
        }
        half *= 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sine(hz: f32, amplitude: f32) -> Vec<f32> {
        (0..4096)
            .map(|n| amplitude * (TAU * hz * n as f32 / 48_000.0).sin())
            .collect()
    }

    #[test]
    fn a_tone_peaks_in_its_own_band() {
        for hz in [100.0f32, 1_000.0, 8_000.0] {
            let levels = spectrum(&sine(hz, 1.0), 48_000, 32);
            let peak = (0..32)
                .max_by(|a, b| levels[*a].total_cmp(&levels[*b]))
                .unwrap();
            let expected = 32.0 * (hz / LOWEST_HZ).ln() / (HIGHEST_HZ / LOWEST_HZ).ln();
            assert!(
                (peak as f32 + 0.5 - expected).abs() <= 1.5,
                "{hz} Hz: {peak}"
            );
            assert!(levels[peak] > 0.95, "{hz} Hz: {}", levels[peak]);
        }
    }

    #[test]
    fn quiet_is_lower_and_silence_is_empty() {
        let loud = spectrum(&sine(1_000.0, 1.0), 48_000, 1)[0];
        let quiet = spectrum(&sine(1_000.0, 0.1), 48_000, 1)[0];
        assert!((loud - quiet - 20.0 / -FLOOR_DB).abs() < 0.01);
        assert_eq!(spectrum(&[0.0; 4096], 48_000, 4), [0.0; 4]);
        assert_eq!(spectrum(&[], 48_000, 2), [0.0; 2]);
        assert_eq!(spectrum(&[f32::NAN; 64], 0, 2).len(), 2);
    }
}
