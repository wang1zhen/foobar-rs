//! Dedicated audio thread: commands in, events out, no rodio types in the API.
//!
//! The thread owns the output device and turns commands into changes of the
//! shared deck. Commands are processed as they arrive; deck events, device
//! errors and reconnects are checked at least every [`POLL_INTERVAL`].

use std::{
    path::PathBuf,
    sync::{
        Arc, Mutex,
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use fb_core::{Segment, Transfer};
use rodio::{
    CpalErrorKind, Device, DeviceSinkBuilder, DeviceTrait, MixerDeviceSink,
    cpal::{self, traits::HostTrait},
};

use crate::{
    AudioError,
    deck::{Deck, DeckEvent, DeckSource, SharedDeck, Voice, lock},
    eq::EqSettings,
    reader::{Format, Input},
};

/// How often the worker checks for events while no command arrives.
pub const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Waits before each attempt to reopen an interrupted live stream.
const RECONNECT_DELAYS: [Duration; 5] = [
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
    Duration::from_secs(20),
];
/// A connection that lasted this long resets the attempt counter.
const STABLE_CONNECTION: Duration = Duration::from_secs(30);
/// Pause between attempts to open an output device after losing it.
const DEVICE_RETRY: Duration = Duration::from_secs(2);

/// Identifies one playback. Events carry the token of the playback they belong
/// to, so stale events from an earlier track can be ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaybackToken(pub u64);

/// Per-track loudness adjustment on top of the user's volume.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Level {
    pub gain: f32,
    /// Upper bound of volume times gain, to keep the track's peak unclipped.
    pub ceiling: f32,
}

impl Default for Level {
    fn default() -> Self {
        Self {
            gain: 1.0,
            ceiling: 1.0,
        }
    }
}

/// A local file, or part of one, to play.
#[derive(Clone, Debug, PartialEq)]
pub struct FileTrack {
    pub token: PlaybackToken,
    pub path: PathBuf,
    pub segment: Option<Segment>,
    pub level: Level,
}

#[derive(Debug)]
pub enum AudioCommand {
    Play(FileTrack),
    /// Track that follows the current one without a gap; replaces an earlier
    /// choice. [`AudioEvent::Advanced`] reports the change-over.
    SetNext(Option<FileTrack>),
    /// A live stream is reopened after an interruption instead of ending.
    PlayStream {
        token: PlaybackToken,
        url: String,
        live: bool,
    },
    /// Plays `part` while `transfer` is still writing it. Once the transfer is
    /// complete the finished file `path` is used for seeking.
    PlayGrowing {
        token: PlaybackToken,
        part: PathBuf,
        path: PathBuf,
        transfer: Arc<Transfer>,
    },
    Pause,
    Resume,
    Stop,
    Seek(Duration),
    SetVolume(f32),
    SetLevel(PlaybackToken, Level),
    SetEq(EqSettings),
    /// Output device id from [`output_devices`]; `None` follows the default.
    SetDevice(Option<String>),
    Shutdown,
}

#[derive(Debug)]
pub enum AudioEvent {
    Started {
        token: PlaybackToken,
        duration: Option<Duration>,
    },
    /// The track queued with [`AudioCommand::SetNext`] took over.
    Advanced {
        token: PlaybackToken,
        duration: Option<Duration>,
    },
    Ended {
        token: PlaybackToken,
    },
    /// A live stream was interrupted; attempt `attempt` of `limit` is scheduled.
    /// Success is reported as another [`AudioEvent::Started`].
    Reconnecting {
        token: PlaybackToken,
        attempt: usize,
        limit: usize,
    },
    Error {
        token: PlaybackToken,
        message: String,
    },
    /// The output device changed other than as requested.
    Device(DeviceEvent),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceEvent {
    /// The chosen device is unavailable; the default one is in use.
    Fallback,
    /// No device is available. Playback waits and continues when one is.
    Lost(String),
    /// Playing again after [`DeviceEvent::Lost`].
    Restored,
}

/// An output device the user can choose.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputDevice {
    pub id: String,
    pub name: String,
}

/// Lists output devices. Probing hardware can take a moment: keep it off the
/// UI thread.
pub fn output_devices() -> Result<Vec<OutputDevice>, AudioError> {
    let devices = cpal::default_host()
        .output_devices()
        .map_err(|err| AudioError::OutputUnavailable(err.to_string()))?;
    Ok(devices
        .filter_map(|device| {
            let id = device.id().ok()?.to_string();
            let name = device
                .description()
                .map_or_else(|_| id.clone(), |description| description.name().to_owned());
            Some(OutputDevice { id, name })
        })
        .collect())
}

/// Reads what is being played, for a spectrum display.
#[derive(Clone)]
pub struct ScopeReader(SharedDeck);

impl ScopeReader {
    /// The most recent [`crate::SCOPE_SAMPLES`] samples sent to the device,
    /// mixed to mono, and their sample rate.
    pub fn read(&self) -> (Vec<f32>, u32) {
        lock(&self.0).scope()
    }
}

/// Control surface for the audio thread. Dropping it stops the thread.
pub struct AudioHandle {
    tx: Sender<AudioCommand>,
    rx: Receiver<AudioEvent>,
    deck: SharedDeck,
    thread: Option<JoinHandle<()>>,
}

impl AudioHandle {
    /// Opens the output device with id `device`, or the default one, on a
    /// dedicated thread.
    ///
    /// Returns [`AudioError::OutputUnavailable`] (not a panic) when no usable
    /// device exists, e.g. on a headless machine.
    pub fn spawn(device: Option<String>) -> Result<Self, AudioError> {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        let deck: SharedDeck = Arc::new(Mutex::new(Deck::new()));
        let thread_deck = Arc::clone(&deck);
        let (ready_tx, ready_rx) = mpsc::channel();

        let thread = thread::Builder::new()
            .name("fb-audio-worker".into())
            .spawn(move || {
                let mut worker = Worker::new(thread_deck, events_tx);
                worker.device = device;
                let opened = worker.open_output();
                let failed = opened.is_err();
                let _ = ready_tx.send(opened.map_err(AudioError::OutputUnavailable));
                if !failed {
                    worker.run(&rx);
                }
            })
            .map_err(|err| AudioError::Worker(err.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                rx: events_rx,
                deck,
                thread: Some(thread),
            }),
            Ok(Err(err)) => Err(err),
            Err(_) => Err(AudioError::Worker(
                "worker exited while opening the output device".into(),
            )),
        }
    }

    pub fn send(&self, command: AudioCommand) -> Result<(), AudioError> {
        self.tx
            .send(command)
            .map_err(|_| AudioError::Worker("worker thread is not running".into()))
    }

    pub fn try_recv(&self) -> Result<AudioEvent, TryRecvError> {
        self.rx.try_recv()
    }

    /// Position in the track `token`; `None` unless it is the current one.
    pub fn position(&self, token: PlaybackToken) -> Option<Duration> {
        lock(&self.deck).position(token)
    }

    pub fn scope_reader(&self) -> ScopeReader {
        ScopeReader(Arc::clone(&self.deck))
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Sends [`AudioCommand::Shutdown`] and waits for the thread to exit.
    pub fn shutdown(mut self) -> Result<(), AudioError> {
        let _ = self.tx.send(AudioCommand::Shutdown);
        if let Some(handle) = self.thread.take() {
            handle
                .join()
                .map_err(|_| AudioError::Worker("worker thread panicked".into()))?;
        }
        Ok(())
    }
}

/// What the current playback reads from.
enum Media {
    File {
        path: PathBuf,
        segment: Option<Segment>,
    },
    Growing {
        path: PathBuf,
        transfer: Arc<Transfer>,
    },
    Stream {
        url: String,
        live: bool,
    },
}

struct Current {
    token: PlaybackToken,
    media: Media,
    /// When a live stream last started playing.
    started: Option<Instant>,
}

/// Pending attempt to reopen a live stream.
struct Reconnect {
    token: PlaybackToken,
    url: String,
    at: Instant,
}

/// Delay before attempt `attempt` (1-based), or `None` when giving up.
fn reconnect_delay(attempt: usize) -> Option<Duration> {
    RECONNECT_DELAYS.get(attempt.checked_sub(1)?).copied()
}

fn file_voice(track: &FileTrack) -> Voice {
    let input = Input::File {
        path: track.path.clone(),
        segment: track.segment,
    };
    Voice::new(track.token, input, Duration::ZERO, track.level)
}

fn find_device(id: &str) -> Option<Device> {
    cpal::default_host()
        .output_devices()
        .ok()?
        .find(|device| device.id().is_ok_and(|found| found.to_string() == id))
}

struct Worker {
    deck: SharedDeck,
    events: Sender<AudioEvent>,
    paused: bool,
    current: Option<Current>,
    next: Option<FileTrack>,
    reconnect: Option<Reconnect>,
    attempts: usize,
    /// Chosen device id; `None` for the default.
    device: Option<String>,
    /// Owns the OS stream. `None` while no device is available.
    sink: Option<MixerDeviceSink>,
    /// Set by the stream of `sink` when it breaks.
    broken: Receiver<String>,
    retry_device: Option<Instant>,
}

impl Worker {
    fn new(deck: SharedDeck, events: Sender<AudioEvent>) -> Self {
        Self {
            deck,
            events,
            paused: false,
            current: None,
            next: None,
            reconnect: None,
            attempts: 0,
            device: None,
            sink: None,
            broken: mpsc::channel().1,
            retry_device: None,
        }
    }

    fn send(&self, event: AudioEvent) {
        let _ = self.events.send(event);
    }

    /// Opens the chosen device, falling back to the default one.
    fn open_output(&mut self) -> Result<(), String> {
        // Some devices allow a single stream only, so close the old one first.
        self.sink = None;
        self.retry_device = None;
        if let Some(id) = &self.device {
            if let Some(device) = find_device(id)
                && self.open_device(device).is_ok()
            {
                return Ok(());
            }
            self.send(AudioEvent::Device(DeviceEvent::Fallback));
        }
        let host = cpal::default_host();
        let default = host
            .default_output_device()
            .ok_or_else(|| "no output device found".to_owned())
            .and_then(|device| self.open_device(device));
        let Err(message) = default else {
            return Ok(());
        };
        for device in host.output_devices().into_iter().flatten() {
            if self.open_device(device).is_ok() {
                return Ok(());
            }
        }
        Err(message)
    }

    fn open_device(&mut self, device: Device) -> Result<(), String> {
        let (tx, broken) = mpsc::channel();
        let mut sink = DeviceSinkBuilder::from_device(device)
            .map_err(|err| err.to_string())?
            .with_error_callback(move |err: rodio::CpalError| {
                if matches!(
                    err.kind(),
                    CpalErrorKind::DeviceNotAvailable
                        | CpalErrorKind::HostUnavailable
                        | CpalErrorKind::StreamInvalidated
                ) {
                    let _ = tx.send(err.to_string());
                }
            })
            .open_sink_or_fallback()
            .map_err(|err| err.to_string())?;
        sink.log_on_drop(false);
        let (channels, rate) = (sink.config().channel_count(), sink.config().sample_rate());
        lock(&self.deck).set_output(Format {
            rate: rate.get(),
            channels: usize::from(channels.get()),
        });
        sink.mixer()
            .add(DeckSource::new(Arc::clone(&self.deck), channels, rate));
        self.sink = Some(sink);
        self.broken = broken;
        Ok(())
    }

    fn reopen_output(&mut self, was_lost: bool) {
        match self.open_output() {
            Ok(()) if was_lost => self.send(AudioEvent::Device(DeviceEvent::Restored)),
            Ok(()) => {}
            Err(message) => {
                self.retry_device = Some(Instant::now() + DEVICE_RETRY);
                if !was_lost {
                    self.send(AudioEvent::Device(DeviceEvent::Lost(message)));
                }
            }
        }
    }

    fn poll_output(&mut self) {
        if self.broken.try_recv().is_ok() {
            self.reopen_output(false);
        } else if self.retry_device.is_some_and(|at| Instant::now() >= at) {
            self.reopen_output(true);
        }
    }

    /// Drops whatever is playing without reporting it.
    fn reset(&mut self) {
        lock(&self.deck).stop();
        self.current = None;
        self.next = None;
        self.reconnect = None;
        self.attempts = 0;
        self.paused = false;
    }

    fn start(&mut self, token: PlaybackToken, media: Media, voice: Voice) {
        let mut deck = lock(&self.deck);
        deck.play(voice);
        deck.set_paused(self.paused);
        drop(deck);
        self.current = Some(Current {
            token,
            media,
            started: None,
        });
    }

    fn play_stream(&mut self, token: PlaybackToken, url: String, live: bool) {
        let input = Input::Stream { url: url.clone() };
        let voice = Voice::new(token, input, Duration::ZERO, Level::default());
        self.start(token, Media::Stream { url, live }, voice);
    }

    fn schedule_reconnect(&mut self, token: PlaybackToken, url: String) {
        self.attempts += 1;
        let Some(delay) = reconnect_delay(self.attempts) else {
            self.reset();
            self.send(AudioEvent::Error {
                token,
                message: format!("stream {url} was interrupted"),
            });
            return;
        };
        self.reconnect = Some(Reconnect {
            token,
            url,
            at: Instant::now() + delay,
        });
        self.send(AudioEvent::Reconnecting {
            token,
            attempt: self.attempts,
            limit: RECONNECT_DELAYS.len(),
        });
    }

    fn poll_reconnect(&mut self) {
        // A paused stream has no reason to connect.
        if self.paused {
            return;
        }
        if let Some(reconnect) = self.reconnect.take_if(|next| Instant::now() >= next.at) {
            self.play_stream(reconnect.token, reconnect.url, true);
        }
    }

    fn seek(&mut self, target: Duration) {
        let Some(current) = &mut self.current else {
            return;
        };
        // The decoder of a growing file cannot seek; the finished file can.
        if let Media::Growing { path, transfer } = &current.media
            && transfer.is_complete()
        {
            current.media = Media::File {
                path: path.clone(),
                segment: None,
            };
        }
        let Media::File { path, segment } = &current.media else {
            return;
        };
        let input = Input::File {
            path: path.clone(),
            segment: *segment,
        };
        let level = lock(&self.deck).level();
        let voice = Voice::new(current.token, input, target, level);
        lock(&self.deck).replace_current(voice);
    }

    fn poll_deck(&mut self) {
        let events = lock(&self.deck).take_events();
        for event in events {
            self.handle_deck_event(event);
        }
    }

    fn handle_deck_event(&mut self, event: DeckEvent) {
        if let DeckEvent::Advanced { token, duration } = event {
            if let Some(next) = self.next.take_if(|next| next.token == token) {
                self.current = Some(Current {
                    token,
                    media: Media::File {
                        path: next.path,
                        segment: next.segment,
                    },
                    started: None,
                });
                self.send(AudioEvent::Advanced { token, duration });
            }
            return;
        }
        let (DeckEvent::Started { token, .. }
        | DeckEvent::Advanced { token, .. }
        | DeckEvent::Ended { token }
        | DeckEvent::Failed { token, .. }) = &event;
        let Some(current) = self
            .current
            .as_mut()
            .filter(|current| current.token == *token)
        else {
            return;
        };
        let live = match &current.media {
            Media::Stream { url, live: true } => Some(url.clone()),
            _ => None,
        };
        match event {
            DeckEvent::Started { token, duration } => {
                current.started = Some(Instant::now());
                self.send(AudioEvent::Started { token, duration });
            }
            DeckEvent::Ended { token } => {
                let stable = current
                    .started
                    .is_some_and(|started| started.elapsed() >= STABLE_CONNECTION);
                self.current = None;
                if let Some(url) = live {
                    if stable {
                        self.attempts = 0;
                    }
                    self.schedule_reconnect(token, url);
                } else {
                    self.reset();
                    self.send(AudioEvent::Ended { token });
                }
            }
            DeckEvent::Failed { token, message } => {
                self.current = None;
                match live {
                    // Only an interruption is retried; a bad address fails
                    // right away.
                    Some(url) if self.attempts > 0 => self.schedule_reconnect(token, url),
                    _ => {
                        self.reset();
                        self.send(AudioEvent::Error { token, message });
                    }
                }
            }
            DeckEvent::Advanced { .. } => {}
        }
    }

    /// Returns `false` when the worker should stop.
    fn handle(&mut self, command: AudioCommand) -> bool {
        match command {
            AudioCommand::Shutdown => return false,
            AudioCommand::Play(track) => {
                self.reset();
                let voice = file_voice(&track);
                let media = Media::File {
                    path: track.path,
                    segment: track.segment,
                };
                self.start(track.token, media, voice);
            }
            AudioCommand::SetNext(next) => {
                // Meaningless once the track it should follow has ended.
                if self.current.is_some() {
                    let voice = next.as_ref().map(file_voice);
                    lock(&self.deck).set_next(voice);
                    self.next = next;
                }
            }
            AudioCommand::PlayStream { token, url, live } => {
                self.reset();
                self.play_stream(token, url, live);
            }
            AudioCommand::PlayGrowing {
                token,
                part,
                path,
                transfer,
            } => {
                self.reset();
                let input = Input::Growing {
                    part,
                    transfer: Arc::clone(&transfer),
                };
                let voice = Voice::new(token, input, Duration::ZERO, Level::default());
                self.start(token, Media::Growing { path, transfer }, voice);
            }
            AudioCommand::Pause => {
                self.paused = true;
                lock(&self.deck).set_paused(true);
            }
            AudioCommand::Resume => {
                self.paused = false;
                lock(&self.deck).set_paused(false);
            }
            AudioCommand::Stop => self.reset(),
            AudioCommand::Seek(target) => self.seek(target),
            AudioCommand::SetVolume(volume) => lock(&self.deck).set_volume(volume),
            AudioCommand::SetLevel(token, level) => lock(&self.deck).set_level(token, level),
            AudioCommand::SetEq(settings) => lock(&self.deck).set_eq(settings),
            AudioCommand::SetDevice(device) => {
                self.device = device;
                let was_lost = self.sink.is_none();
                self.reopen_output(was_lost);
            }
        }
        true
    }

    fn run(&mut self, commands: &Receiver<AudioCommand>) {
        loop {
            let command = match commands.recv_timeout(POLL_INTERVAL) {
                Ok(command) => Some(command),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            };
            // First, so that the command applies to the track that is playing.
            self.poll_deck();
            if let Some(command) = command
                && !self.handle(command)
            {
                return;
            }
            self.poll_reconnect();
            self.poll_output();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spawn_reports_missing_device_instead_of_panicking() {
        match AudioHandle::spawn(None) {
            Ok(handle) => handle.shutdown().expect("worker shuts down cleanly"),
            Err(err) => assert!(
                matches!(err, AudioError::OutputUnavailable(_)),
                "unexpected startup error: {err}"
            ),
        }
    }

    /// Worker without a device; pulling the source drives playback.
    fn offline_worker() -> (Worker, Receiver<AudioEvent>, DeckSource) {
        use std::num::NonZero;
        let deck: SharedDeck = Arc::new(Mutex::new(Deck::new()));
        lock(&deck).set_output(Format {
            rate: 8_000,
            channels: 1,
        });
        let output = DeckSource::new(
            Arc::clone(&deck),
            NonZero::new(1).unwrap(),
            NonZero::new(8_000).unwrap(),
        );
        let (events, rx) = mpsc::channel();
        (Worker::new(deck, events), rx, output)
    }

    /// Plays until the next event.
    fn wait(
        worker: &mut Worker,
        events: &Receiver<AudioEvent>,
        output: &mut DeckSource,
    ) -> AudioEvent {
        for _ in 0..2_000 {
            worker.poll_deck();
            if let Ok(event) = events.try_recv() {
                return event;
            }
            let _ = output.by_ref().take(512).count();
            thread::sleep(Duration::from_millis(1));
        }
        panic!("no event");
    }

    /// One second of 8 kHz mono PCM.
    fn wav() -> Vec<u8> {
        let mut wav = b"RIFF".to_vec();
        wav.extend((36u32 + 16_000).to_le_bytes());
        wav.extend(b"WAVEfmt ");
        wav.extend(16u32.to_le_bytes());
        wav.extend([1, 0, 1, 0]);
        wav.extend(8_000u32.to_le_bytes());
        wav.extend(16_000u32.to_le_bytes());
        wav.extend([2, 0, 16, 0]);
        wav.extend(b"data");
        wav.extend(16_000u32.to_le_bytes());
        wav.resize(44 + 16_000, 1);
        wav
    }

    fn file(token: u64, path: &std::path::Path) -> FileTrack {
        FileTrack {
            token: PlaybackToken(token),
            path: path.to_owned(),
            segment: None,
            level: Level::default(),
        }
    }

    #[test]
    fn growing_file_plays_early_and_seeks_after_completion() {
        let dir = tempfile::tempdir().unwrap();
        let (part, path) = (dir.path().join("a.part"), dir.path().join("a.wav"));
        let wav = wav();
        std::fs::write(&part, &wav).unwrap();
        let transfer = Arc::new(Transfer::default());
        transfer.advance(wav.len() as u64 / 2);

        let (mut worker, events, mut output) = offline_worker();
        let token = PlaybackToken(1);
        worker.handle(AudioCommand::PlayGrowing {
            token,
            part: part.clone(),
            path: path.clone(),
            transfer: Arc::clone(&transfer),
        });
        let event = wait(&mut worker, &events, &mut output);
        assert!(matches!(event, AudioEvent::Started { .. }), "{event:?}");
        let target = Duration::from_millis(700);
        worker.handle(AudioCommand::Seek(target));
        assert!(lock(&worker.deck).position(token).unwrap() < target);

        transfer.advance(wav.len() as u64);
        std::fs::rename(&part, &path).unwrap();
        transfer.finish(true);
        worker.handle(AudioCommand::Seek(target));
        assert_eq!(lock(&worker.deck).position(token), Some(target));
        let event = wait(&mut worker, &events, &mut output);
        assert!(matches!(event, AudioEvent::Ended { .. }), "{event:?}");
    }

    #[test]
    fn queued_track_advances_and_can_be_withdrawn() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        std::fs::write(&path, wav()).unwrap();
        let (mut worker, events, mut output) = offline_worker();
        worker.handle(AudioCommand::Play(file(1, &path)));
        worker.handle(AudioCommand::SetNext(Some(file(2, &path))));
        worker.handle(AudioCommand::SetNext(Some(file(3, &path))));
        let mut next = || wait(&mut worker, &events, &mut output);
        assert!(matches!(next(), AudioEvent::Started { .. }));
        let event = next();
        assert!(
            matches!(
                event,
                AudioEvent::Advanced {
                    token: PlaybackToken(3),
                    duration: Some(_)
                }
            ),
            "{event:?}"
        );
        worker.handle(AudioCommand::SetNext(Some(file(4, &path))));
        worker.handle(AudioCommand::SetNext(None));
        let event = wait(&mut worker, &events, &mut output);
        assert!(
            matches!(
                event,
                AudioEvent::Ended {
                    token: PlaybackToken(3)
                }
            ),
            "{event:?}"
        );
        // Too late to follow anything.
        worker.handle(AudioCommand::SetNext(Some(file(5, &path))));
        assert!(worker.next.is_none());
    }

    #[test]
    fn a_paused_track_is_announced_but_does_not_advance() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.wav");
        std::fs::write(&path, wav()).unwrap();
        let (mut worker, events, mut output) = offline_worker();
        worker.handle(AudioCommand::Play(file(1, &path)));
        worker.handle(AudioCommand::Pause);
        assert!(matches!(
            wait(&mut worker, &events, &mut output),
            AudioEvent::Started { .. }
        ));
        assert!(output.by_ref().take(20_000).all(|sample| sample == 0.0));
        assert_eq!(
            lock(&worker.deck).position(PlaybackToken(1)),
            Some(Duration::ZERO)
        );
    }

    #[test]
    fn interrupted_live_stream_backs_off_then_gives_up() {
        let (mut worker, events, mut output) = offline_worker();
        let token = PlaybackToken(3);
        // An address that never worked is not retried.
        worker.handle(AudioCommand::PlayStream {
            token,
            url: "http://127.0.0.1:1/live".into(),
            live: true,
        });
        let event = wait(&mut worker, &events, &mut output);
        assert!(matches!(event, AudioEvent::Error { .. }), "{event:?}");

        worker.schedule_reconnect(token, "http://127.0.0.1:1/live".into());
        for expected in 1..=RECONNECT_DELAYS.len() {
            match wait(&mut worker, &events, &mut output) {
                AudioEvent::Reconnecting { attempt, .. } => assert_eq!(attempt, expected),
                other => panic!("unexpected event: {other:?}"),
            }
            // Not due yet.
            worker.poll_reconnect();
            assert!(worker.current.is_none());
            worker.reconnect.as_mut().unwrap().at = Instant::now();
            worker.poll_reconnect();
        }
        let event = wait(&mut worker, &events, &mut output);
        assert!(matches!(event, AudioEvent::Error { .. }), "{event:?}");
        assert!(worker.reconnect.is_none());
    }

    #[test]
    fn stop_cancels_a_pending_reconnect() {
        let (mut worker, _events, _output) = offline_worker();
        worker.schedule_reconnect(PlaybackToken(4), "http://127.0.0.1:1/live".into());
        worker.handle(AudioCommand::Stop);
        assert!(worker.reconnect.is_none());
        assert_eq!(worker.attempts, 0);
    }

    /// Formats without a built-in decoder. Needs `ffmpeg`, like the feature.
    #[test]
    fn opus_and_wavpack_play_through_ffmpeg() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("a.wav");
        std::fs::write(&source, wav()).unwrap();
        for name in ["a.opus", "a.wv"] {
            let path = dir.path().join(name);
            let encoded = std::process::Command::new("ffmpeg")
                .args(["-v", "error", "-i"])
                .args([&source, &path])
                .status();
            if !encoded.is_ok_and(|status| status.success()) {
                eprintln!("skipped {name}: ffmpeg cannot encode it here");
                continue;
            }
            let (mut worker, events, mut output) = offline_worker();
            worker.handle(AudioCommand::Play(file(1, &path)));
            worker.handle(AudioCommand::SetNext(Some(file(2, &source))));
            worker.handle(AudioCommand::Seek(Duration::from_millis(500)));
            let event = wait(&mut worker, &events, &mut output);
            assert!(
                matches!(event, AudioEvent::Started { .. }),
                "{name}: {event:?}"
            );
            let event = wait(&mut worker, &events, &mut output);
            assert!(
                matches!(event, AudioEvent::Advanced { .. }),
                "{name}: {event:?}"
            );
        }
    }
}
