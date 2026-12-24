//! Renders the current track, and the one after it without a gap.
//!
//! The output device pulls from a [`DeckSource`]; the worker thread controls
//! the shared [`Deck`]. Nothing here blocks: missing data plays as silence.

use std::{
    sync::{Arc, Mutex, MutexGuard, PoisonError, mpsc::TryRecvError},
    time::Duration,
};

use rodio::{ChannelCount, SampleRate, Source};

use crate::{
    eq::{EqSettings, Equalizer},
    reader::{Block, Format, Input, Reader},
    resample::Resampler,
    worker::{Level, PlaybackToken},
};

/// Frames rendered per lock.
const RENDER_FRAMES: usize = 512;
/// Mono samples kept for the spectrum display.
pub const SCOPE_SAMPLES: usize = 4096;

#[derive(Debug, PartialEq)]
pub(crate) enum DeckEvent {
    Started {
        token: PlaybackToken,
        duration: Option<Duration>,
    },
    /// The queued track took over from the one before it.
    Advanced {
        token: PlaybackToken,
        duration: Option<Duration>,
    },
    Ended {
        token: PlaybackToken,
    },
    Failed {
        token: PlaybackToken,
        message: String,
    },
}

/// One track being decoded.
pub(crate) struct Voice {
    token: PlaybackToken,
    reader: Reader,
    level: Level,
    /// Where decoding started.
    base: Duration,
    played: Duration,
    format: Option<Format>,
    data: Vec<f32>,
    offset: usize,
    duration: Option<Duration>,
    opened: bool,
    announced: bool,
    /// Took over from another track, so it is announced as `Advanced`.
    follows: bool,
    failure: Option<String>,
}

impl Voice {
    pub(crate) fn new(token: PlaybackToken, input: Input, base: Duration, level: Level) -> Self {
        Self {
            token,
            reader: Reader::spawn(input, base),
            level,
            base,
            played: Duration::ZERO,
            format: None,
            data: Vec::new(),
            offset: 0,
            duration: None,
            opened: false,
            announced: false,
            follows: false,
            failure: None,
        }
    }

    fn position(&self) -> Duration {
        self.base + self.played
    }

    fn announcement(&self) -> DeckEvent {
        let (token, duration) = (self.token, self.duration);
        if self.follows {
            DeckEvent::Advanced { token, duration }
        } else {
            DeckEvent::Started { token, duration }
        }
    }

    /// Makes unplayed samples available if they are decoded.
    fn fill(&mut self) -> Result<(), TryRecvError> {
        while self.offset >= self.data.len() {
            match self.reader.try_next()? {
                Block::Opened { duration } => {
                    self.opened = true;
                    self.duration = duration;
                }
                Block::Samples { format, data } => {
                    self.format = Some(format);
                    self.data = data;
                    self.offset = 0;
                }
                Block::Failed(message) => {
                    self.failure = Some(message);
                    return Err(TryRecvError::Disconnected);
                }
            }
        }
        Ok(())
    }
}

pub(crate) struct Deck {
    output: Format,
    current: Option<Voice>,
    next: Option<Voice>,
    paused: bool,
    volume: f32,
    /// Amplitude applied last, ramped to the target to avoid clicks.
    amplitude: f32,
    equalizer: Equalizer,
    resampler: Resampler,
    ready: Vec<f32>,
    ready_offset: usize,
    events: Vec<DeckEvent>,
    scope: Vec<f32>,
    scope_at: usize,
}

impl Deck {
    pub(crate) fn new() -> Self {
        let output = Format {
            rate: 48_000,
            channels: 2,
        };
        Self {
            output,
            current: None,
            next: None,
            paused: false,
            volume: 1.0,
            amplitude: 0.0,
            equalizer: Equalizer::new(EqSettings::default()),
            resampler: Resampler::new(output.rate, output.rate, output.channels),
            ready: Vec::new(),
            ready_offset: 0,
            events: Vec::new(),
            scope: vec![0.0; SCOPE_SAMPLES],
            scope_at: 0,
        }
    }

    /// Adapts to a (new) output device; the current track keeps playing.
    pub(crate) fn set_output(&mut self, output: Format) {
        self.output = output;
        self.resampler = Resampler::new(output.rate, output.rate, output.channels);
        self.discard_rendered();
    }

    fn discard_rendered(&mut self) {
        self.ready.clear();
        self.ready_offset = 0;
        self.resampler.reset();
    }

    pub(crate) fn play(&mut self, voice: Voice) {
        self.current = Some(voice);
        self.next = None;
        self.paused = false;
        self.amplitude = 0.0;
        self.discard_rendered();
        self.equalizer.reset();
    }

    /// Replaces the voice of the same track, keeping what is queued after it.
    /// Does nothing if that track is no longer the current one.
    pub(crate) fn replace_current(&mut self, voice: Voice) {
        let Some(current) = &mut self.current else {
            return;
        };
        if current.token != voice.token {
            return;
        }
        let announced = current.announced;
        *current = Voice { announced, ..voice };
        self.amplitude = 0.0;
        self.discard_rendered();
        self.equalizer.reset();
    }

    pub(crate) fn set_next(&mut self, voice: Option<Voice>) {
        self.next = voice;
    }

    pub(crate) fn stop(&mut self) {
        self.current = None;
        self.next = None;
        self.paused = false;
        self.discard_rendered();
        self.scope.fill(0.0);
    }

    pub(crate) fn set_paused(&mut self, paused: bool) {
        self.paused = paused;
        if paused {
            self.amplitude = 0.0;
        }
    }

    pub(crate) fn set_volume(&mut self, volume: f32) {
        self.volume = volume.clamp(0.0, 1.0);
    }

    pub(crate) fn set_level(&mut self, token: PlaybackToken, level: Level) {
        for voice in [&mut self.current, &mut self.next].into_iter().flatten() {
            if voice.token == token {
                voice.level = level;
            }
        }
    }

    pub(crate) fn level(&self) -> Level {
        self.current
            .as_ref()
            .map_or_else(Level::default, |voice| voice.level)
    }

    pub(crate) fn set_eq(&mut self, settings: EqSettings) {
        self.equalizer.set(settings);
    }

    /// Position in the track `token`, if that is the current one.
    pub(crate) fn position(&self, token: PlaybackToken) -> Option<Duration> {
        self.current
            .as_ref()
            .filter(|voice| voice.token == token)
            .map(Voice::position)
    }

    /// The most recent [`SCOPE_SAMPLES`] mono samples, oldest first.
    pub(crate) fn scope(&self) -> (Vec<f32>, u32) {
        let (newer, older) = self.scope.split_at(self.scope_at);
        ([older, newer].concat(), self.output.rate)
    }

    pub(crate) fn take_events(&mut self) -> Vec<DeckEvent> {
        // Also announces a track while paused, when nothing is rendered.
        if let Some(voice) = &mut self.current
            && !voice.announced
        {
            let state = voice.fill();
            self.announce();
            if state == Err(TryRecvError::Disconnected) {
                self.finish_current();
            }
        }
        std::mem::take(&mut self.events)
    }

    /// Reports the current track once its duration is known.
    fn announce(&mut self) {
        if let Some(voice) = &mut self.current
            && voice.opened
            && !voice.announced
        {
            voice.announced = true;
            self.events.push(voice.announcement());
        }
    }

    /// Ends the current track and moves on to the queued one, if any.
    fn finish_current(&mut self) {
        let Some(voice) = self.current.take() else {
            return;
        };
        if voice.follows && !voice.announced {
            // The listener must know which track the next event is about.
            self.events.push(voice.announcement());
        }
        if let Some(message) = voice.failure {
            self.next = None;
            self.events.push(DeckEvent::Failed {
                token: voice.token,
                message,
            });
            return;
        }
        let Some(mut next) = self.next.take() else {
            self.resampler.flush(&mut self.ready);
            self.events.push(DeckEvent::Ended { token: voice.token });
            return;
        };
        let _ = next.fill();
        next.follows = true;
        self.current = Some(next);
        self.announce();
    }

    /// Fills `out`, padding with silence when there is nothing to play.
    fn render(&mut self, out: &mut [f32]) {
        self.ready.drain(..self.ready_offset);
        self.ready_offset = 0;
        while !self.paused && self.ready.len() < out.len() {
            let Some(voice) = &mut self.current else {
                break;
            };
            match voice.fill() {
                Ok(()) => {
                    self.announce();
                    self.render_chunk();
                }
                Err(TryRecvError::Empty) => {
                    self.announce();
                    break;
                }
                Err(TryRecvError::Disconnected) => self.finish_current(),
            }
        }
        let count = if self.paused {
            0
        } else {
            self.ready.len().min(out.len())
        };
        out[..count].copy_from_slice(&self.ready[..count]);
        out[count..].fill(0.0);
        self.ready_offset = count;
        for frame in out.chunks_exact(self.output.channels) {
            self.scope[self.scope_at] = frame.iter().sum::<f32>() / frame.len() as f32;
            self.scope_at = (self.scope_at + 1) % SCOPE_SAMPLES;
        }
    }

    /// Processes up to [`RENDER_FRAMES`] decoded frames into `ready`.
    fn render_chunk(&mut self) {
        let Some(voice) = &mut self.current else {
            return;
        };
        let Some(format) = voice.format else {
            return;
        };
        let samples = (voice.data.len() - voice.offset).min(RENDER_FRAMES * format.channels);
        // A block that ends mid-frame would shift the channels: drop the rest.
        let frames = samples / format.channels;
        if frames == 0 {
            voice.offset = voice.data.len();
            return;
        }
        let chunk = &mut voice.data[voice.offset..voice.offset + frames * format.channels];
        self.equalizer.process(chunk, format);

        let target = (self.volume * voice.level.gain).min(voice.level.ceiling);
        let step = (target - self.amplitude) / frames as f32;
        let mut mixed = Vec::with_capacity(frames * self.output.channels);
        for frame in chunk.chunks_exact(format.channels) {
            self.amplitude += step;
            push_frame(frame, self.output.channels, self.amplitude, &mut mixed);
        }
        self.amplitude = target;

        voice.offset += frames * format.channels;
        voice.played += Duration::from_secs_f64(frames as f64 / f64::from(format.rate));
        if self.resampler.rates().0 != format.rate {
            self.resampler.flush(&mut self.ready);
            self.resampler = Resampler::new(format.rate, self.output.rate, self.output.channels);
        }
        self.resampler.push(&mixed, &mut self.ready);
    }
}

/// Maps one frame to `channels` output channels, scaled by `amplitude`.
fn push_frame(frame: &[f32], channels: usize, amplitude: f32, out: &mut Vec<f32>) {
    match (frame, channels) {
        ([mono], _) => {
            out.extend(
                (0..channels).map(|channel| if channel < 2 { mono * amplitude } else { 0.0 }),
            );
        }
        ([left, right, rest @ ..], 1 | 2) if !rest.is_empty() || channels == 1 => {
            // Usual order is L R C LFE then surrounds; keep the centre audible.
            const SIDE: f32 = std::f32::consts::FRAC_1_SQRT_2;
            let (mut left, mut right, mut sum) = (*left, *right, 1.0);
            for (index, sample) in rest.iter().enumerate() {
                match index {
                    0 if rest.len() != 2 => {
                        left += sample * SIDE;
                        right += sample * SIDE;
                        sum += SIDE;
                    }
                    1 if rest.len() > 2 => {}
                    _ if index % 2 == 0 => {
                        left += sample * SIDE;
                        sum += SIDE;
                    }
                    _ => right += sample * SIDE,
                }
            }
            let scale = amplitude / sum;
            if channels == 1 {
                out.push((left + right) * 0.5 * scale);
            } else {
                out.extend([left * scale, right * scale]);
            }
        }
        _ => out
            .extend((0..channels).map(|channel| frame.get(channel).map_or(0.0, |s| s * amplitude))),
    }
}

pub(crate) type SharedDeck = Arc<Mutex<Deck>>;

pub(crate) fn lock(deck: &Mutex<Deck>) -> MutexGuard<'_, Deck> {
    deck.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Endless source that hands the deck's output to a device.
pub(crate) struct DeckSource {
    deck: SharedDeck,
    channels: ChannelCount,
    rate: SampleRate,
    buffer: Vec<f32>,
    at: usize,
}

impl DeckSource {
    pub(crate) fn new(deck: SharedDeck, channels: ChannelCount, rate: SampleRate) -> Self {
        let buffer = vec![0.0; RENDER_FRAMES * usize::from(channels.get())];
        Self {
            deck,
            channels,
            rate,
            at: buffer.len(),
            buffer,
        }
    }
}

impl Iterator for DeckSource {
    type Item = f32;

    fn next(&mut self) -> Option<f32> {
        if self.at == self.buffer.len() {
            lock(&self.deck).render(&mut self.buffer);
            self.at = 0;
        }
        let sample = self.buffer[self.at];
        self.at += 1;
        Some(sample)
    }
}

impl Source for DeckSource {
    fn current_span_len(&self) -> Option<usize> {
        None
    }

    fn channels(&self) -> ChannelCount {
        self.channels
    }

    fn sample_rate(&self) -> SampleRate {
        self.rate
    }

    fn total_duration(&self) -> Option<Duration> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use fb_core::Segment;
    use std::{path::Path, thread};

    const RATE: u32 = 8_000;

    /// Mono 16-bit WAV of `samples`.
    fn wav(rate: u32, samples: &[i16]) -> Vec<u8> {
        let bytes = samples.len() as u32 * 2;
        let mut wav = b"RIFF".to_vec();
        wav.extend((36 + bytes).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(rate.to_le_bytes());
        wav.extend((rate * 2).to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(bytes.to_le_bytes());
        wav.extend(samples.iter().flat_map(|sample| sample.to_le_bytes()));
        wav
    }

    /// Distinct, never-zero values so gaps and repeats are visible.
    fn ramp(range: std::ops::Range<usize>) -> Vec<i16> {
        range.map(|i| (i % 30_000) as i16 + 1_000).collect()
    }

    fn voice(token: u64, path: &Path, segment: Option<Segment>) -> Voice {
        Voice::new(
            PlaybackToken(token),
            Input::File {
                path: path.to_owned(),
                segment,
            },
            Duration::ZERO,
            Level::default(),
        )
    }

    fn deck() -> Deck {
        let mut deck = Deck::new();
        deck.set_output(Format {
            rate: RATE,
            channels: 1,
        });
        deck
    }

    /// Renders until the deck runs dry; drops silence from waiting for threads.
    fn play_out(deck: &mut Deck) -> Vec<i16> {
        let mut played = Vec::new();
        for _ in 0..20_000 {
            let mut block = [0.0; 256];
            deck.render(&mut block);
            if block.iter().all(|sample| *sample == 0.0) {
                if deck.current.is_none() {
                    break;
                }
                thread::sleep(Duration::from_millis(1));
            }
            // Zero samples only ever come from starvation or the end.
            played.extend(
                block
                    .iter()
                    .filter(|sample| **sample != 0.0)
                    .map(|sample| (sample * 32_768.0).round() as i16),
            );
        }
        played
    }

    fn assert_same_after_ramp(played: &[i16], expected: &[i16]) {
        assert_eq!(played.len(), expected.len());
        // The first chunk fades in.
        assert_eq!(played[RENDER_FRAMES..], expected[RENDER_FRAMES..]);
    }

    #[test]
    fn queued_track_follows_without_a_gap() {
        let dir = tempfile::tempdir().unwrap();
        let (a, b) = (dir.path().join("a.wav"), dir.path().join("b.wav"));
        std::fs::write(&a, wav(RATE, &ramp(0..10_001))).unwrap();
        std::fs::write(&b, wav(RATE, &ramp(10_001..20_000))).unwrap();
        let mut deck = deck();
        deck.play(voice(1, &a, None));
        deck.set_next(Some(voice(2, &b, None)));
        assert_same_after_ramp(&play_out(&mut deck), &ramp(0..20_000));
        let events = deck.take_events();
        assert!(
            matches!(
                events.as_slice(),
                [
                    DeckEvent::Started {
                        token: PlaybackToken(1),
                        duration: Some(_)
                    },
                    DeckEvent::Advanced {
                        token: PlaybackToken(2),
                        ..
                    },
                    DeckEvent::Ended {
                        token: PlaybackToken(2)
                    },
                ]
            ),
            "{events:?}"
        );
    }

    #[test]
    fn segments_of_one_file_join_exactly() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("album.wav");
        std::fs::write(&path, wav(RATE, &ramp(0..24_000))).unwrap();
        // A CUE frame boundary that is not a whole number of samples.
        let cut = Duration::from_secs_f64(1.0 + 37.0 / 75.0);
        let mut deck = deck();
        deck.play(voice(
            1,
            &path,
            Some(Segment {
                start: Duration::ZERO,
                end: Some(cut),
            }),
        ));
        deck.set_next(Some(voice(
            2,
            &path,
            Some(Segment {
                start: cut,
                end: None,
            }),
        )));
        assert_same_after_ramp(&play_out(&mut deck), &ramp(0..24_000));
        assert!(deck.take_events().iter().any(|event| matches!(
            event,
            DeckEvent::Advanced { duration: Some(duration), .. }
                if duration.abs_diff(Duration::from_secs(3) - cut) < Duration::from_millis(1)
        )));
    }

    #[test]
    fn a_queued_file_that_fails_is_announced_first() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        std::fs::write(&path, wav(RATE, &ramp(0..1_000))).unwrap();
        let mut deck = deck();
        deck.play(voice(1, &path, None));
        deck.set_next(Some(voice(2, Path::new("/nonexistent.wav"), None)));
        play_out(&mut deck);
        let events = deck.take_events();
        assert!(
            matches!(
                events.as_slice(),
                [
                    DeckEvent::Started { .. },
                    DeckEvent::Advanced {
                        token: PlaybackToken(2),
                        duration: None
                    },
                    DeckEvent::Failed {
                        token: PlaybackToken(2),
                        ..
                    },
                ]
            ),
            "{events:?}"
        );
    }

    #[test]
    fn a_missing_file_fails_and_clears_the_queue() {
        let mut deck = deck();
        deck.play(voice(1, Path::new("/nonexistent.wav"), None));
        for _ in 0..1_000 {
            let events = deck.take_events();
            if !events.is_empty() {
                assert!(matches!(events[0], DeckEvent::Failed { .. }));
                assert!(deck.current.is_none());
                return;
            }
            thread::sleep(Duration::from_millis(1));
        }
        panic!("no failure reported");
    }

    #[test]
    fn channel_mapping_keeps_every_speaker_audible() {
        let map = |frame: &[f32], channels| {
            let mut out = Vec::new();
            push_frame(frame, channels, 1.0, &mut out);
            out
        };
        assert_eq!(map(&[0.5], 2), [0.5, 0.5]);
        assert_eq!(map(&[0.5, 0.25], 2), [0.5, 0.25]);
        assert_eq!(map(&[1.0, 0.0], 1), [0.5]);
        assert_eq!(map(&[0.5, 0.25], 4), [0.5, 0.25, 0.0, 0.0]);
        let centre = map(&[0.0, 0.0, 1.0, 0.0, 0.0, 0.0], 2);
        assert!(centre[0] > 0.2 && centre[0] == centre[1]);
        let full = map(&[1.0; 6], 2);
        assert!(full.iter().all(|sample| *sample <= 1.0), "{full:?}");
    }
}
