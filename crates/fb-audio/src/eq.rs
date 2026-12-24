//! Five-band peaking EQ.
//!
//! Bands sit at 60, 230, 910, 3600 and 14000 Hz with Q = 1.0, using RBJ
//! peaking-biquad coefficients. Settings change while playing: only the
//! coefficients are replaced, the filter state carries over.

use crate::reader::Format;

/// Number of peaking bands.
pub const BANDS: usize = 5;

/// Centre frequencies of the five bands in Hz.
pub const FREQUENCIES_HZ: [f32; BANDS] = [60.0, 230.0, 910.0, 3600.0, 14000.0];

/// Quality factor shared by all bands.
pub const Q: f32 = 1.0;

const MAX_GAIN_DB: f32 = 12.0;

/// Per-band gains. Values are clamped to ±12 dB; non-finite values become 0 dB.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EqSettings {
    pub gains_db: [f32; BANDS],
}

impl Default for EqSettings {
    fn default() -> Self {
        Self::neutral()
    }
}

impl EqSettings {
    pub const BANDS: usize = BANDS;
    pub const FREQUENCIES_HZ: [f32; BANDS] = FREQUENCIES_HZ;
    pub const Q: f32 = Q;

    pub fn neutral() -> Self {
        Self {
            gains_db: [0.0; BANDS],
        }
    }

    /// Returns a copy with every gain finite and inside ±12 dB.
    pub fn clamp(self) -> Self {
        let mut gains_db = self.gains_db;
        for gain in &mut gains_db {
            *gain = if gain.is_finite() {
                gain.clamp(-MAX_GAIN_DB, MAX_GAIN_DB)
            } else {
                0.0
            };
        }
        Self { gains_db }
    }
}

/// Peaking biquad in direct form I.
#[derive(Clone, Copy)]
struct Biquad {
    b0: f32,
    b1: f32,
    b2: f32,
    a1: f32,
    a2: f32,
    x1: f32,
    x2: f32,
    y1: f32,
    y2: f32,
}

impl Biquad {
    fn identity() -> Self {
        Self {
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn peaking(sample_rate: f32, frequency: f32, q: f32, gain_db: f32) -> Self {
        let gain_db = if gain_db.is_finite() {
            gain_db.clamp(-MAX_GAIN_DB, MAX_GAIN_DB)
        } else {
            0.0
        };
        if !sample_rate.is_finite() || sample_rate <= 0.0 || !q.is_finite() || q <= 0.0 {
            return Self::identity();
        }

        // Keep the centre below Nyquist; no panic even for absurdly low rates.
        let frequency = frequency.min(sample_rate * 0.49);
        let a = 10f32.powf(gain_db / 40.0);
        let w0 = 2.0 * std::f32::consts::PI * frequency / sample_rate;
        let cos_w0 = w0.cos();
        let alpha = w0.sin() / (2.0 * q);

        let a0 = 1.0 + alpha / a;
        if !a0.is_finite() || a0 == 0.0 {
            return Self::identity();
        }

        Self {
            b0: (1.0 + alpha * a) / a0,
            b1: (-2.0 * cos_w0) / a0,
            b2: (1.0 - alpha * a) / a0,
            a1: (-2.0 * cos_w0) / a0,
            a2: (1.0 - alpha / a) / a0,
            x1: 0.0,
            x2: 0.0,
            y1: 0.0,
            y2: 0.0,
        }
    }

    fn process(&mut self, x: f32) -> f32 {
        let y = self.b0 * x + self.b1 * self.x1 + self.b2 * self.x2
            - self.a1 * self.y1
            - self.a2 * self.y2;
        self.x2 = self.x1;
        self.x1 = x;
        self.y2 = self.y1;
        self.y1 = y;
        y
    }
}

fn filters_for(sample_rate: u32, settings: EqSettings) -> [Biquad; BANDS] {
    let sample_rate = sample_rate as f32;
    std::array::from_fn(|band| {
        Biquad::peaking(
            sample_rate,
            FREQUENCIES_HZ[band],
            Q,
            settings.gains_db[band],
        )
    })
}

/// Applies the five bands in series to interleaved samples.
pub(crate) struct Equalizer {
    settings: EqSettings,
    format: Option<Format>,
    /// One set of filters per channel.
    filters: Vec<[Biquad; BANDS]>,
}

impl Equalizer {
    pub(crate) fn new(settings: EqSettings) -> Self {
        Self {
            settings: settings.clamp(),
            format: None,
            filters: Vec::new(),
        }
    }

    pub(crate) fn set(&mut self, settings: EqSettings) {
        self.settings = settings.clamp();
        let Some(format) = self.format else {
            return;
        };
        let updated = filters_for(format.rate, self.settings);
        for channel in &mut self.filters {
            for (filter, new) in channel.iter_mut().zip(updated) {
                *filter = Biquad {
                    x1: filter.x1,
                    x2: filter.x2,
                    y1: filter.y1,
                    y2: filter.y2,
                    ..new
                };
            }
        }
    }

    /// Forgets the signal so far, e.g. after a seek.
    pub(crate) fn reset(&mut self) {
        self.format = None;
    }

    /// `samples` must hold whole frames.
    pub(crate) fn process(&mut self, samples: &mut [f32], format: Format) {
        if self.format != Some(format) {
            self.format = Some(format);
            self.filters = vec![filters_for(format.rate, self.settings); format.channels];
        }
        if self.settings == EqSettings::neutral() {
            return;
        }
        for frame in samples.chunks_exact_mut(format.channels) {
            for (sample, filters) in frame.iter_mut().zip(&mut self.filters) {
                for filter in filters {
                    *sample = filter.process(*sample);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &[f32], channels: usize, rate: u32, settings: EqSettings) -> Vec<f32> {
        let mut output = input.to_vec();
        Equalizer::new(settings).process(&mut output, Format { rate, channels });
        output
    }

    fn sine(frames: usize) -> Vec<f32> {
        (0..frames)
            .map(|i| (2.0 * std::f32::consts::PI * 910.0 * i as f32 / 48_000.0).sin())
            .collect()
    }

    fn peak(samples: &[f32]) -> f32 {
        samples
            .iter()
            .fold(0.0f32, |max, sample| max.max(sample.abs()))
    }

    const BOOST: EqSettings = EqSettings {
        gains_db: [0.0, 0.0, 6.0, 0.0, 0.0],
    };

    #[test]
    fn neutral_settings_pass_samples_through() {
        let input = sine(64);
        assert_eq!(run(&input, 2, 48_000, EqSettings::neutral()), input);
    }

    #[test]
    fn a_boosted_band_raises_the_level() {
        let input = sine(4_800);
        let output = run(&input, 1, 48_000, BOOST);
        assert!(output.iter().all(|sample| sample.is_finite()));
        assert!(peak(&output[1_000..]) > peak(&input) * 1.3);
    }

    #[test]
    fn absurd_sample_rates_stay_finite() {
        let settings = EqSettings {
            gains_db: [12.0; BANDS],
        };
        for rate in [1, 192_000] {
            let output = run(&sine(200), 1, rate, settings);
            assert!(output.iter().all(|sample| sample.is_finite()));
        }
    }

    #[test]
    fn changing_settings_mid_signal_does_not_jump() {
        let format = Format {
            rate: 48_000,
            channels: 1,
        };
        let mut samples = sine(4_800);
        let mut equalizer = Equalizer::new(BOOST);
        let (before, after) = samples.split_at_mut(2_400);
        equalizer.process(before, format);
        equalizer.set(EqSettings {
            gains_db: [0.0, 0.0, 5.0, 0.0, 0.0],
        });
        equalizer.process(after, format);
        let step = samples
            .windows(2)
            .map(|pair| (pair[1] - pair[0]).abs())
            .fold(0.0, f32::max);
        assert!(step < 0.3, "{step}");
    }

    #[test]
    fn clamp_bounds_gains_and_neutral_clears_them() {
        let settings = EqSettings {
            gains_db: [-99.0, f32::NAN, f32::INFINITY, 3.0, 99.0],
        }
        .clamp();
        assert_eq!(settings.gains_db, [-12.0, 0.0, 0.0, 3.0, 12.0]);
        assert_eq!(EqSettings::neutral().gains_db, [0.0; BANDS]);
    }
}
