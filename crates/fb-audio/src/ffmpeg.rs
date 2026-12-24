//! Decodes formats the built-in decoders lack (Opus, WavPack, APE, …) by
//! reading PCM from an `ffmpeg` child process.
//!
//! The binary comes from `FOOBAR_RS_FFMPEG` or `PATH`, as for the converter.

use std::{
    ffi::OsString,
    io::{self, BufReader, Read},
    path::Path,
    process::{Child, ChildStdout, Command, Stdio},
    time::Duration,
};

use crate::reader::{Format, Pcm};

pub(crate) struct Ffmpeg {
    child: Child,
    stdout: BufReader<ChildStdout>,
    format: Format,
}

impl Ffmpeg {
    pub(crate) fn open(path: &Path, start: Duration) -> Result<Self, String> {
        let program =
            std::env::var_os("FOOBAR_RS_FFMPEG").unwrap_or_else(|| OsString::from("ffmpeg"));
        let mut command = Command::new(program);
        command.args(["-v", "error", "-nostdin"]);
        if !start.is_zero() {
            command
                .arg("-ss")
                .arg(format!("{:.6}", start.as_secs_f64()));
        }
        command
            .arg("-i")
            .arg(path)
            .args(["-map", "0:a:0", "-c:a", "pcm_f32le", "-f", "wav", "pipe:1"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = command.spawn().map_err(|err| match err.kind() {
            io::ErrorKind::NotFound => {
                format!("{} needs ffmpeg, which was not found", path.display())
            }
            _ => format!("could not start ffmpeg: {err}"),
        })?;
        let stdout = child.stdout.take().ok_or("ffmpeg has no output pipe")?;
        let mut stdout = BufReader::with_capacity(64 * 1024, stdout);
        match read_wav_header(&mut stdout) {
            Ok(format) => {
                // Unread warnings would eventually fill the pipe and stall it.
                if let Some(mut stderr) = child.stderr.take() {
                    std::thread::spawn(move || io::copy(&mut stderr, &mut io::sink()));
                }
                Ok(Self {
                    child,
                    stdout,
                    format,
                })
            }
            Err(err) => {
                let _ = child.kill();
                let mut message = String::new();
                if let Some(stderr) = child.stderr.take() {
                    let _ = stderr.take(4096).read_to_string(&mut message);
                }
                let _ = child.wait();
                let message = message.trim();
                Err(format!(
                    "ffmpeg could not decode {}: {}",
                    path.display(),
                    if message.is_empty() {
                        err.to_string()
                    } else {
                        message.to_owned()
                    }
                ))
            }
        }
    }
}

impl Pcm for Ffmpeg {
    fn read(&mut self, out: &mut Vec<f32>, samples: usize) -> Format {
        let mut bytes = vec![0; samples * 4];
        let mut filled = 0;
        while filled < bytes.len() {
            match self.stdout.read(&mut bytes[filled..]) {
                Ok(0) => break,
                Ok(read) => filled += read,
                Err(err) if err.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => break,
            }
        }
        out.extend(
            bytes[..filled]
                .as_chunks::<4>()
                .0
                .iter()
                .map(|bytes| f32::from_le_bytes(*bytes)),
        );
        self.format
    }

    fn duration(&self) -> Option<Duration> {
        None
    }
}

impl Drop for Ffmpeg {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Reads up to the start of the sample data. Sizes are unknown in a pipe, so
/// only the `fmt ` chunk matters.
fn read_wav_header(input: &mut impl Read) -> io::Result<Format> {
    let invalid = |message| io::Error::new(io::ErrorKind::InvalidData, message);
    let mut riff = [0; 12];
    input.read_exact(&mut riff)?;
    if &riff[..4] != b"RIFF" || &riff[8..] != b"WAVE" {
        return Err(invalid("not a WAV stream"));
    }
    let mut format = None;
    loop {
        let mut header = [0; 8];
        input.read_exact(&mut header)?;
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
        match &header[..4] {
            b"data" => return format.ok_or_else(|| invalid("missing fmt chunk")),
            b"fmt " if (16..=1024).contains(&size) => {
                let mut fmt = vec![0; size as usize];
                input.read_exact(&mut fmt)?;
                let channels = u16::from_le_bytes([fmt[2], fmt[3]]);
                let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                if channels == 0 || rate == 0 {
                    return Err(invalid("empty audio format"));
                }
                format = Some(Format {
                    rate,
                    channels: usize::from(channels),
                });
            }
            _ => {
                let padded = u64::from(size) + u64::from(size % 2);
                io::copy(&mut input.by_ref().take(padded), &mut io::sink())?;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_skips_unknown_chunks() {
        let mut wav = b"RIFF\xff\xff\xff\xffWAVELIST\x03\0\0\0abc\0fmt \x10\0\0\0".to_vec();
        wav.extend(3u16.to_le_bytes());
        wav.extend(2u16.to_le_bytes());
        wav.extend(96_000u32.to_le_bytes());
        wav.extend([0; 8]);
        wav.extend(b"data\xff\xff\xff\xff");
        wav.extend(1.0f32.to_le_bytes());
        let mut input = wav.as_slice();
        let format = read_wav_header(&mut input).unwrap();
        assert_eq!((format.rate, format.channels), (96_000, 2));
        assert_eq!(input, 1.0f32.to_le_bytes());
        assert!(read_wav_header(&mut b"nonsense....".as_slice()).is_err());
    }
}
