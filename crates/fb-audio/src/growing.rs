//! Reads a file while another thread is still downloading it.

use std::{
    fs::File,
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    sync::Arc,
};

use fb_core::{Availability, Transfer};

/// Sequential reader that waits for the writer to flush more bytes.
///
/// Like [`crate::HttpStream`] it blocks while data is missing and never seeks,
/// so formats that need the end of the file first (some MP4) fail to open and
/// have to wait for the complete download. A failed or cancelled [`Transfer`]
/// ends the read with an error immediately.
pub struct GrowingFile {
    file: File,
    offset: u64,
    transfer: Arc<Transfer>,
}

impl GrowingFile {
    pub fn open(path: &Path, transfer: Arc<Transfer>) -> io::Result<Self> {
        Ok(Self {
            // The handle stays valid when the finished file is renamed.
            file: File::open(path)?,
            offset: 0,
            transfer,
        })
    }
}

impl Read for GrowingFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.transfer.wait_past(self.offset) {
            Availability::Ready => {
                let read = self.file.read(buf)?;
                self.offset += read as u64;
                Ok(read)
            }
            Availability::End => Ok(0),
            Availability::Failed => Err(io::Error::other("the download was interrupted")),
        }
    }
}

impl Seek for GrowingFile {
    fn seek(&mut self, _pos: SeekFrom) -> io::Result<u64> {
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "a file that is still downloading is not seekable",
        ))
    }
}

#[cfg(test)]
mod tests {
    use std::{io::Write, thread, time::Duration};

    use super::*;

    #[test]
    fn follows_the_writer_across_a_rename_until_the_end() {
        let dir = std::env::temp_dir().join(format!("fb-growing-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let part = dir.join("a.part");
        let dest = dir.join("a.flac");
        let mut writer = File::create(&part).unwrap();
        let transfer = Arc::new(Transfer::default());
        let mut reader = GrowingFile::open(&part, Arc::clone(&transfer)).unwrap();

        let progress = Arc::clone(&transfer);
        let thread = thread::spawn(move || {
            for chunk in [b"abc", b"def"] {
                thread::sleep(Duration::from_millis(10));
                writer.write_all(chunk).unwrap();
                progress.advance(3);
            }
            drop(writer);
            std::fs::rename(&part, &dest).unwrap();
            progress.finish(true);
        });
        let mut text = String::new();
        reader.read_to_string(&mut text).unwrap();
        assert_eq!(text, "abcdef");
        thread.join().unwrap();

        std::fs::remove_dir_all(&dir).unwrap();
    }
}
