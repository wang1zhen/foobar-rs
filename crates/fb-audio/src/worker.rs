//! Dedicated audio thread: commands in, events out, no rodio types in the API.
//!
//! The handle keeps only channels and an atomic position, so the UI/core never
//! owns a [`rodio::Player`]. Commands are processed at most every
//! [`POLL_INTERVAL`]; [`AudioHandle::position`] is refreshed on the same tick.

use std::{
    fs::File,
    io::BufReader,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc::{self, Receiver, RecvTimeoutError, Sender, TryRecvError},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use fb_core::Transfer;
use rodio::{Decoder, DeviceSinkBuilder, Player, Source};

use crate::{
    AudioError,
    eq::{EqSettings, EqSource},
    growing::GrowingFile,
    stream::HttpStream,
};

/// How often the worker drains commands and refreshes the reported position.
pub const POLL_INTERVAL: Duration = Duration::from_millis(200);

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
/// rodio keeps reporting the previous source's position until the output device
/// has pulled from the new one.
const POSITION_SETTLE: Duration = Duration::from_millis(100);

/// Identifies one playback. Events carry the token of the playback they belong
/// to, so stale events from an earlier track can be ignored.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PlaybackToken(pub u64);

#[derive(Debug)]
pub enum AudioCommand {
    Play {
        token: PlaybackToken,
        path: PathBuf,
    },
    /// A live stream is reopened after an interruption instead of ending.
    PlayStream {
        token: PlaybackToken,
        url: String,
        live: bool,
    },
    /// Plays `part` while `transfer` is still writing it. Once the transfer is
    /// complete the finished file `path` is used for seeking and EQ changes.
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
    SetEq(EqSettings),
    Shutdown,
}

#[derive(Debug)]
pub enum AudioEvent {
    Started {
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
}

/// Control surface for the audio thread. Dropping it stops the thread.
pub struct AudioHandle {
    tx: Sender<AudioCommand>,
    rx: Receiver<AudioEvent>,
    position: Arc<AtomicU64>,
    thread: Option<JoinHandle<()>>,
}

impl AudioHandle {
    /// Opens the default output device on a dedicated thread.
    ///
    /// Returns [`AudioError::OutputUnavailable`] (not a panic) when no usable
    /// device exists, e.g. on a headless machine.
    pub fn spawn() -> Result<Self, AudioError> {
        let (tx, rx) = mpsc::channel();
        let (events_tx, events_rx) = mpsc::channel();
        let position = Arc::new(AtomicU64::new(0));
        let thread_position = Arc::clone(&position);
        let (ready_tx, ready_rx) = mpsc::channel();

        let thread = thread::Builder::new()
            .name("fb-audio-worker".into())
            .spawn(move || run(rx, events_tx, thread_position, ready_tx))
            .map_err(|err| AudioError::Worker(err.to_string()))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                tx,
                rx: events_rx,
                position,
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

    /// Position of the current track, refreshed by the worker.
    pub fn position(&self) -> Duration {
        Duration::from_micros(self.position.load(Ordering::Relaxed))
    }

    pub fn is_finished(&self) -> bool {
        self.thread.as_ref().is_none_or(JoinHandle::is_finished)
    }

    /// Sends [`AudioCommand::Shutdown`] and waits for the thread to exit.
    pub fn shutdown(mut self) -> Result<(), AudioError> {
        let _ = self.tx.send(AudioCommand::Shutdown);
        self.join_inner()
    }

    /// Waits for the thread to exit without sending a command.
    pub fn join(mut self) -> Result<(), AudioError> {
        self.join_inner()
    }

    fn join_inner(&mut self) -> Result<(), AudioError> {
        if let Some(handle) = self.thread.take() {
            handle
                .join()
                .map_err(|_| AudioError::Worker("worker thread panicked".into()))?;
        }
        Ok(())
    }
}

/// Token that may receive a natural-end event: only the current track, once.
fn ended_token(current: Option<PlaybackToken>, finished: bool) -> Option<PlaybackToken> {
    current.filter(|_| finished)
}

fn open_stream(url: &str) -> Result<Decoder<HttpStream>, String> {
    let stream = HttpStream::open(url).map_err(|err| err.to_string())?;
    Decoder::builder()
        .with_data(stream)
        .build()
        .map_err(|err| format!("could not decode stream {url}: {err}"))
}

fn open_file(path: &PathBuf) -> Result<Decoder<BufReader<File>>, AudioError> {
    let file = File::open(path).map_err(|source| AudioError::Open {
        path: path.clone(),
        source,
    })?;
    Decoder::try_from(file).map_err(|source| AudioError::Decode {
        path: path.clone(),
        source,
    })
}

fn open_growing(part: &Path, transfer: Arc<Transfer>) -> Result<Decoder<GrowingFile>, AudioError> {
    let file = GrowingFile::open(part, transfer).map_err(|source| AudioError::Open {
        path: part.to_owned(),
        source,
    })?;
    Decoder::builder()
        .with_data(file)
        .build()
        .map_err(|source| AudioError::Decode {
            path: part.to_owned(),
            source,
        })
}

/// What the current playback reads from.
enum Input {
    File(PathBuf),
    Growing {
        path: PathBuf,
        transfer: Arc<Transfer>,
    },
    Stream {
        url: String,
        live: bool,
    },
}

impl Input {
    /// Local file that can be reopened at any position.
    fn reopenable(&self) -> Option<&PathBuf> {
        match self {
            Self::File(path) => Some(path),
            Self::Growing { path, transfer } => transfer.is_complete().then_some(path),
            Self::Stream { .. } => None,
        }
    }
}

struct Current {
    token: PlaybackToken,
    input: Input,
    started: Instant,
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

struct Worker {
    player: Player,
    events: Sender<AudioEvent>,
    position: Arc<AtomicU64>,
    eq: EqSettings,
    paused: bool,
    current: Option<Current>,
    reconnect: Option<Reconnect>,
    attempts: usize,
}

impl Worker {
    fn send(&self, event: AudioEvent) {
        let _ = self.events.send(event);
    }

    fn error(&self, token: PlaybackToken, message: impl ToString) {
        self.send(AudioEvent::Error {
            token,
            message: message.to_string(),
        });
    }

    /// Drops whatever is playing without reporting it.
    fn reset(&mut self) {
        self.player.stop();
        self.player.clear();
        self.current = None;
        self.reconnect = None;
        self.attempts = 0;
        self.paused = false;
        self.position.store(0, Ordering::Relaxed);
    }

    fn start<S>(&mut self, token: PlaybackToken, input: Input, source: S)
    where
        S: Source<Item = f32> + Send + 'static,
    {
        let duration = source.total_duration();
        self.player.append(EqSource::new(source, self.eq));
        if !self.paused {
            self.player.play();
        }
        self.current = Some(Current {
            token,
            input,
            started: Instant::now(),
        });
        self.send(AudioEvent::Started { token, duration });
    }

    fn play_file(&mut self, token: PlaybackToken, path: PathBuf) {
        self.reset();
        match open_file(&path) {
            Ok(decoder) => self.start(token, Input::File(path), decoder),
            Err(err) => self.error(token, err),
        }
    }

    fn play_growing(
        &mut self,
        token: PlaybackToken,
        part: &Path,
        path: PathBuf,
        transfer: Arc<Transfer>,
    ) {
        self.reset();
        match open_growing(part, Arc::clone(&transfer)) {
            Ok(decoder) => self.start(token, Input::Growing { path, transfer }, decoder),
            Err(err) => self.error(token, err),
        }
    }

    fn play_stream(&mut self, token: PlaybackToken, url: String, live: bool) {
        match open_stream(&url) {
            Ok(decoder) => self.start(token, Input::Stream { url, live }, decoder),
            // Only an interruption is retried; a bad address fails right away.
            Err(_) if live && self.attempts > 0 => self.schedule_reconnect(token, url),
            Err(message) => {
                self.reset();
                self.error(token, message);
            }
        }
    }

    fn schedule_reconnect(&mut self, token: PlaybackToken, url: String) {
        self.attempts += 1;
        let Some(delay) = reconnect_delay(self.attempts) else {
            self.reset();
            self.error(token, format!("stream {url} was interrupted"));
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
        let Some(current) = &self.current else {
            return;
        };
        // The decoder of a growing file cannot seek; the finished file can.
        if matches!(current.input, Input::Growing { .. }) && current.input.reopenable().is_some() {
            self.rebuild(target);
            return;
        }
        if let Err(source) = self.player.try_seek(target) {
            self.error(
                current.token,
                AudioError::Seek {
                    position: target,
                    source,
                },
            );
        }
    }

    /// Reopens the current local file at `resume_at`, e.g. to apply a new EQ.
    /// Streams and unfinished downloads keep playing unchanged.
    fn rebuild(&mut self, resume_at: Duration) {
        let Some((token, path)) = self
            .current
            .as_ref()
            .and_then(|current| Some((current.token, current.input.reopenable()?.clone())))
        else {
            return;
        };
        let paused = self.paused;
        self.reset();
        self.paused = paused;
        let decoder = match open_file(&path) {
            Ok(opened) => opened,
            Err(err) => {
                self.paused = false;
                self.error(token, err);
                return;
            }
        };
        self.player.append(EqSource::new(decoder, self.eq));
        if let Err(source) = self.player.try_seek(resume_at) {
            self.error(
                token,
                AudioError::Seek {
                    position: resume_at,
                    source,
                },
            );
        }
        if paused {
            self.player.pause();
        } else {
            self.player.play();
        }
        self.current = Some(Current {
            token,
            input: Input::File(path),
            started: Instant::now(),
        });
        self.position
            .store(resume_at.as_micros() as u64, Ordering::Relaxed);
    }

    fn poll_end(&mut self) {
        let settled = |current: &Current| current.started.elapsed() >= POSITION_SETTLE;
        if self.current.as_ref().is_some_and(settled) {
            let position = self.player.get_pos();
            self.position
                .store(position.as_micros() as u64, Ordering::Relaxed);
        }
        // The end is when the player has drained, never a comparison with the
        // position: that would be stale right after a track change, and tagged
        // durations can be wrong.
        let Some(token) = ended_token(
            self.current.as_ref().map(|current| current.token),
            self.player.empty(),
        ) else {
            return;
        };
        let Some(current) = self.current.take() else {
            return;
        };
        match current.input {
            Input::Stream { url, live: true } => {
                if current.started.elapsed() >= STABLE_CONNECTION {
                    self.attempts = 0;
                }
                self.schedule_reconnect(token, url);
            }
            _ => {
                self.paused = false;
                self.send(AudioEvent::Ended { token });
            }
        }
    }

    /// Returns `false` when the worker should stop.
    fn handle(&mut self, command: AudioCommand) -> bool {
        match command {
            AudioCommand::Shutdown => return false,
            AudioCommand::Play { token, path } => self.play_file(token, path),
            AudioCommand::PlayStream { token, url, live } => {
                self.reset();
                self.play_stream(token, url, live);
            }
            AudioCommand::PlayGrowing {
                token,
                part,
                path,
                transfer,
            } => self.play_growing(token, &part, path, transfer),
            AudioCommand::Pause => {
                self.player.pause();
                self.paused = true;
            }
            AudioCommand::Resume => {
                self.player.play();
                self.paused = false;
            }
            AudioCommand::Stop => self.reset(),
            AudioCommand::Seek(target) => self.seek(target),
            AudioCommand::SetVolume(volume) => self.player.set_volume(volume),
            AudioCommand::SetEq(settings) => {
                self.eq = settings.clamp();
                self.rebuild(self.player.get_pos());
            }
        }
        true
    }
}

fn run(
    commands: Receiver<AudioCommand>,
    events: Sender<AudioEvent>,
    position: Arc<AtomicU64>,
    ready: Sender<Result<(), AudioError>>,
) {
    let mut sink = match DeviceSinkBuilder::open_default_sink() {
        Ok(sink) => sink,
        Err(err) => {
            let _ = ready.send(Err(AudioError::OutputUnavailable(err)));
            return;
        }
    };
    sink.log_on_drop(false);
    let player = Player::connect_new(sink.mixer());
    if ready.send(Ok(())).is_err() {
        return;
    }
    let mut worker = Worker {
        player,
        events,
        position,
        eq: EqSettings::default(),
        paused: false,
        current: None,
        reconnect: None,
        attempts: 0,
    };

    loop {
        match commands.recv_timeout(POLL_INTERVAL) {
            Ok(command) => {
                if !worker.handle(command) {
                    break;
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        worker.poll_reconnect();
        worker.poll_end();
    }

    worker.player.stop();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ended_token_matches_only_the_current_finished_track() {
        let token = PlaybackToken(7);
        assert_eq!(ended_token(None, true), None);
        assert_eq!(ended_token(Some(token), false), None);
        assert_eq!(ended_token(Some(token), true), Some(token));
    }

    #[test]
    fn spawn_reports_missing_device_instead_of_panicking() {
        match AudioHandle::spawn() {
            Ok(handle) => handle.shutdown().expect("worker shuts down cleanly"),
            Err(err) => assert!(
                matches!(err, AudioError::OutputUnavailable(_)),
                "unexpected startup error: {err}"
            ),
        }
    }

    /// Worker on a mixer that nobody plays; pulling `output` drives playback.
    fn offline_worker() -> (Worker, Receiver<AudioEvent>, rodio::mixer::MixerSource) {
        use std::num::NonZero;
        let (mixer, output) =
            rodio::mixer::mixer(NonZero::new(1).unwrap(), NonZero::new(8_000).unwrap());
        let (events, rx) = mpsc::channel();
        let worker = Worker {
            player: Player::connect_new(&mixer),
            events,
            position: Arc::default(),
            eq: EqSettings::default(),
            paused: false,
            current: None,
            reconnect: None,
            attempts: 0,
        };
        (worker, rx, output)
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

    #[test]
    fn growing_file_plays_early_and_is_reopenable_after_completion() {
        let dir = std::env::temp_dir().join(format!("fb-worker-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (part, path) = (dir.join("a.part"), dir.join("a.wav"));
        let wav = wav();
        std::fs::write(&part, &wav).unwrap();
        let transfer = Arc::new(Transfer::default());
        transfer.advance(wav.len() as u64);

        let (mut worker, events, mut output) = offline_worker();
        let token = PlaybackToken(1);
        worker.handle(AudioCommand::PlayGrowing {
            token,
            part: part.clone(),
            path: path.clone(),
            transfer: Arc::clone(&transfer),
        });
        assert!(matches!(events.try_recv(), Ok(AudioEvent::Started { .. })));
        assert_eq!(output.by_ref().take(1_000).count(), 1_000);
        // Changing the EQ must not interrupt an unfinished download.
        worker.handle(AudioCommand::SetEq(EqSettings::default()));
        assert!(matches!(
            worker.current.as_ref().unwrap().input,
            Input::Growing { .. }
        ));

        std::fs::rename(&part, &path).unwrap();
        transfer.finish(true);
        let current = worker.current.as_ref().unwrap();
        assert_eq!(current.input.reopenable(), Some(&path));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn interrupted_live_stream_backs_off_then_gives_up() {
        let (mut worker, events, _output) = offline_worker();
        let token = PlaybackToken(3);
        // An address that never worked is not retried.
        worker.handle(AudioCommand::PlayStream {
            token,
            url: "http://127.0.0.1:1/live".into(),
            live: true,
        });
        assert!(matches!(events.try_recv(), Ok(AudioEvent::Error { .. })));

        worker.schedule_reconnect(token, "http://127.0.0.1:1/live".into());
        for expected in 1..=RECONNECT_DELAYS.len() {
            match events.try_recv() {
                Ok(AudioEvent::Reconnecting { attempt, .. }) => assert_eq!(attempt, expected),
                other => panic!("unexpected event: {other:?}"),
            }
            // Not due yet.
            worker.poll_reconnect();
            assert!(events.try_recv().is_err());
            worker.reconnect.as_mut().unwrap().at = Instant::now();
            worker.poll_reconnect();
        }
        assert!(matches!(events.try_recv(), Ok(AudioEvent::Error { .. })));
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

    #[test]
    fn a_stale_position_does_not_end_the_next_track() {
        let dir = std::env::temp_dir().join(format!("fb-stale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.wav");
        std::fs::write(&path, wav()).unwrap();
        let (mut worker, events, mut output) = offline_worker();
        worker.play_file(PlaybackToken(1), path.clone());
        assert!(matches!(events.try_recv(), Ok(AudioEvent::Started { .. })));
        // Play to the end; the player now reports about one second.
        for _ in 0..10_000 {
            output.next();
        }
        worker.poll_end();
        assert!(matches!(events.try_recv(), Ok(AudioEvent::Ended { .. })));

        // Same length again: nothing has been pulled from it yet.
        worker.player.append(open_file(&path).unwrap());
        worker.current = Some(Current {
            token: PlaybackToken(2),
            input: Input::File(path),
            started: Instant::now(),
        });
        worker.poll_end();
        assert!(events.try_recv().is_err(), "must not end before playing");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
