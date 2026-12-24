//! Decoding on a thread of its own, so neither disk, network nor `ffmpeg` can
//! stall the audio callback.

use std::{
    fs::File,
    io::{Read, Seek},
    path::{Path, PathBuf},
    sync::{
        Arc,
        mpsc::{self, Receiver, SyncSender, TryRecvError},
    },
    thread,
    time::Duration,
};

use fb_core::{Segment, Transfer};
use rodio::{Decoder, Source};

use crate::{ffmpeg::Ffmpeg, growing::GrowingFile, stream::HttpStream};

/// Samples per block, and blocks decoded ahead: about 0.7 s of 44.1 kHz stereo.
const BLOCK_SAMPLES: usize = 4096;
const BLOCKS_AHEAD: usize = 16;

/// Extensions the built-in decoders cannot handle.
const FFMPEG_ONLY: [&str; 7] = ["opus", "wv", "ape", "tta", "wma", "dsf", "mpc"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Format {
    pub(crate) rate: u32,
    pub(crate) channels: usize,
}

/// What to decode.
#[derive(Clone, Debug)]
pub(crate) enum Input {
    File {
        path: PathBuf,
        segment: Option<Segment>,
    },
    Growing {
        part: PathBuf,
        transfer: Arc<Transfer>,
    },
    Stream {
        url: String,
    },
}

pub(crate) enum Block {
    /// Always first unless opening failed.
    Opened {
        duration: Option<Duration>,
    },
    Samples {
        format: Format,
        data: Vec<f32>,
    },
    Failed(String),
}

/// Decoded blocks. The thread ends once this is dropped.
pub(crate) struct Reader {
    rx: Receiver<Block>,
}

impl Reader {
    /// Starts decoding `input` at `start`, relative to its segment.
    pub(crate) fn spawn(input: Input, start: Duration) -> Self {
        let (tx, rx) = mpsc::sync_channel(BLOCKS_AHEAD);
        let failed = tx.clone();
        let spawned = thread::Builder::new()
            .name("fb-audio-reader".into())
            .spawn(move || run(&input, start, &tx));
        if let Err(err) = spawned {
            let _ = failed.try_send(Block::Failed(format!("could not start decoding: {err}")));
        }
        Self { rx }
    }

    /// `Empty` means not decoded yet, `Disconnected` the end of the input.
    pub(crate) fn try_next(&self) -> Result<Block, TryRecvError> {
        self.rx.try_recv()
    }
}

fn run(input: &Input, start: Duration, tx: &SyncSender<Block>) {
    let (mut pcm, limit) = match open(input, start) {
        Ok(opened) => opened,
        Err(message) => {
            let _ = tx.send(Block::Failed(message));
            return;
        }
    };
    let duration = match (input, limit) {
        (_, Some(limit)) => Some(start + limit.end.saturating_sub(limit.offset)),
        (
            Input::File {
                segment: Some(segment),
                ..
            },
            None,
        ) => pcm
            .duration()
            .map(|duration| duration.saturating_sub(segment.start)),
        _ => pcm.duration(),
    };
    if tx.send(Block::Opened { duration }).is_err() {
        return;
    }
    let mut remaining = None;
    loop {
        let mut data = Vec::with_capacity(BLOCK_SAMPLES);
        let format = pcm.read(&mut data, BLOCK_SAMPLES);
        if let Some(limit) = limit {
            let left = remaining.get_or_insert_with(|| {
                let frames = frame_at(limit.end, format.rate)
                    .saturating_sub(frame_at(limit.offset, format.rate));
                frames as usize * format.channels
            });
            data.truncate(*left);
            *left -= data.len();
        }
        if data.is_empty() || tx.send(Block::Samples { format, data }).is_err() {
            return;
        }
    }
}

/// Where in the file playback starts and must stop.
#[derive(Clone, Copy)]
struct Limit {
    offset: Duration,
    end: Duration,
}

/// Frame containing `time`. Rounds down like a decoder's seek, so consecutive
/// segments neither overlap nor leave out a frame.
fn frame_at(time: Duration, rate: u32) -> u64 {
    (time.as_nanos() * u128::from(rate) / 1_000_000_000) as u64
}

/// Opened input plus how much of it to play.
fn open(input: &Input, start: Duration) -> Result<(Box<dyn Pcm>, Option<Limit>), String> {
    match input {
        Input::File { path, segment } => {
            let offset = segment.map_or(Duration::ZERO, |segment| segment.start) + start;
            let limit = segment
                .and_then(|segment| segment.end)
                .map(|end| Limit { offset, end });
            Ok((open_file(path, offset)?, limit))
        }
        Input::Growing { part, transfer } => {
            let file = GrowingFile::open(part, Arc::clone(transfer))
                .map_err(|err| format!("could not open {}: {err}", part.display()))?;
            Ok((Box::new(Native::new(decode(file, "download")?)), None))
        }
        Input::Stream { url } => {
            let stream = HttpStream::open(url).map_err(|err| err.to_string())?;
            Ok((Box::new(Native::new(decode(stream, url)?)), None))
        }
    }
}

fn decode<R>(data: R, name: &str) -> Result<Decoder<R>, String>
where
    R: Read + Seek + Send + Sync + 'static,
{
    Decoder::builder()
        .with_data(data)
        .build()
        .map_err(|err| format!("could not decode {name}: {err}"))
}

fn open_file(path: &Path, start: Duration) -> Result<Box<dyn Pcm>, String> {
    let file =
        File::open(path).map_err(|err| format!("could not open {}: {err}", path.display()))?;
    let external = path
        .extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            FFMPEG_ONLY
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        });
    if external {
        return Ok(Box::new(Ffmpeg::open(path, start)?));
    }
    let native = Decoder::try_from(file)
        .map_err(|err| err.to_string())
        .and_then(|mut decoder| {
            if !start.is_zero() {
                decoder.try_seek(start).map_err(|err| err.to_string())?;
            }
            Ok(decoder)
        });
    match native {
        Ok(decoder) => Ok(Box::new(Native::new(decoder))),
        // ffmpeg also copes with unusual variants of supported formats.
        Err(message) => match Ffmpeg::open(path, start) {
            Ok(decoder) => Ok(Box::new(decoder)),
            Err(_) => Err(format!("could not decode {}: {message}", path.display())),
        },
    }
}

/// Interleaved samples in one format per read.
pub(crate) trait Pcm {
    /// Appends at most `samples` samples; none at the end of the input.
    fn read(&mut self, out: &mut Vec<f32>, samples: usize) -> Format;
    /// Length of the whole input.
    fn duration(&self) -> Option<Duration>;
}

struct Native<S> {
    source: S,
    /// First sample after a format change.
    pending: Option<f32>,
}

impl<S: Source> Native<S> {
    fn new(source: S) -> Self {
        Self {
            source,
            pending: None,
        }
    }

    fn format(&self) -> Format {
        Format {
            rate: self.source.sample_rate().get(),
            channels: usize::from(self.source.channels().get()),
        }
    }
}

impl<S: Source> Pcm for Native<S> {
    fn read(&mut self, out: &mut Vec<f32>, samples: usize) -> Format {
        let format = self.format();
        out.extend(self.pending.take());
        while out.len() < samples {
            let Some(sample) = self.source.next() else {
                break;
            };
            if self.format() != format {
                self.pending = Some(sample);
                if out.is_empty() {
                    return self.read(out, samples);
                }
                break;
            }
            out.push(sample);
        }
        format
    }

    fn duration(&self) -> Option<Duration> {
        self.source.total_duration()
    }
}
