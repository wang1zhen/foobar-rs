//! Resumable download into a temporary file that a player may read meanwhile.
//!
//! A server that identifies the file with an `ETag` or `Last-Modified` header
//! lets us continue after a dropped connection, and also later: cancelled and
//! failed downloads then keep their temporary file next to a small description.
//! Without such a header nothing proves that the rest belongs to the same
//! file, so the temporary file is removed as soon as the download stops.

use std::io::SeekFrom;
use std::path::{Path, PathBuf};
use std::time::Duration;

use fb_core::Transfer;
use reqwest::header::{HeaderMap, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use tokio::fs::{self, File, OpenOptions};
use tokio::io::{AsyncSeekExt, AsyncWriteExt};
use url::Url;

use crate::client::check_download_content;
use crate::error::{Error, Result};

/// Maximum time without any response data before a connection is given up.
const IDLE_TIMEOUT: Duration = Duration::from_secs(30);
/// Enough to recognise an error document sent instead of audio.
const PREFIX_BYTES: usize = 8192;
/// Waits before reconnecting. Receiving data starts the list over.
const RETRY_DELAYS: [Duration; 5] = [
    Duration::from_millis(500),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(4),
    Duration::from_secs(8),
];

/// Temporary file used by [`crate::NavidromeClient::download`] for `dest`.
pub fn part_path(dest: &Path) -> PathBuf {
    dest.with_extension("part")
}

/// Description of the file that [`part_path`] is a beginning of.
pub fn part_info_path(dest: &Path) -> PathBuf {
    dest.with_extension("partinfo")
}

/// What identifies one version of a file on the server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Identity {
    /// Strong `ETag` or `Last-Modified`, usable in `If-Range`.
    validator: String,
    total: Option<u64>,
}

impl Identity {
    fn of(headers: &HeaderMap, total: Option<u64>) -> Option<Self> {
        let text = |name| headers.get(name)?.to_str().ok();
        let validator = text(ETAG)
            // Weak tags do not promise identical bytes.
            .filter(|tag| !tag.starts_with("W/"))
            .or_else(|| text(LAST_MODIFIED))?;
        Some(Self {
            validator: validator.to_owned(),
            total,
        })
    }
}

struct Download<'a> {
    dest: &'a Path,
    part: PathBuf,
    progress: &'a Transfer,
    identity: Option<Identity>,
    /// Valid bytes in the temporary file.
    written: u64,
    /// Bytes already announced through `progress`.
    announced: u64,
    /// This download created or continued the temporary file.
    owns_part: bool,
}

impl Drop for Download<'_> {
    fn drop(&mut self) {
        // No effect after a successful `finish(true)`.
        self.progress.finish(false);
        if self.owns_part && self.identity.is_none() {
            let _ = std::fs::remove_file(&self.part);
            let _ = std::fs::remove_file(part_info_path(self.dest));
        }
    }
}

/// Downloads `url()` to `dest` and returns the file size.
pub(crate) async fn run(
    http: &Client,
    url: impl Fn() -> Url,
    dest: &Path,
    progress: &Transfer,
) -> Result<u64> {
    let mut download = Download::open(dest, progress).await;
    let mut failures = 0;
    let mut received = false;
    loop {
        let before = download.written;
        let Err(error) = download.attempt(http, url()).await else {
            return download.complete().await;
        };
        if download.written > before {
            received = true;
            failures = 0;
        }
        let retry = received && download.identity.is_some() && is_transient(&error);
        match RETRY_DELAYS.get(failures) {
            Some(delay) if retry => tokio::time::sleep(*delay).await,
            _ => return Err(error),
        }
        failures += 1;
    }
}

fn is_transient(error: &Error) -> bool {
    match error {
        Error::Transport(_) | Error::Timeout(_) => true,
        Error::HttpStatus(status) => *status >= 500 || *status == 429,
        _ => false,
    }
}

impl<'a> Download<'a> {
    async fn open(dest: &'a Path, progress: &'a Transfer) -> Self {
        let part = part_path(dest);
        let mut download = Self {
            dest,
            part,
            progress,
            identity: None,
            written: 0,
            announced: 0,
            owns_part: false,
        };
        let length = fs::metadata(&download.part).await.map(|meta| meta.len());
        let info = fs::read(part_info_path(dest)).await;
        if let (Ok(length), Ok(info)) = (length, info) {
            if let Ok(identity) = serde_json::from_slice(&info) {
                download.identity = Some(identity);
                download.written = length;
            }
        }
        download
    }

    /// One request; continues after the bytes that are already there.
    async fn attempt(&mut self, http: &Client, url: Url) -> Result<()> {
        let mut request = http.get(url.clone());
        let resuming = match &self.identity {
            Some(identity) if self.written > 0 => {
                if identity.total == Some(self.written) {
                    self.announce();
                    return Ok(());
                }
                request = request
                    .header(RANGE, format!("bytes={}-", self.written))
                    .header(IF_RANGE, &identity.validator);
                true
            }
            _ => false,
        };
        let mut response = idle(request.send()).await?;
        let mut status = response.status();
        if resuming && status == StatusCode::RANGE_NOT_SATISFIABLE {
            // The stored bytes do not fit the file on the server.
            response = idle(http.get(url).send()).await?;
            status = response.status();
        }
        if !status.is_success() {
            return Err(Error::HttpStatus(status.as_u16()));
        }

        if status == StatusCode::PARTIAL_CONTENT {
            let (start, total) = content_range(response.headers())
                .ok_or_else(|| Error::Malformed("invalid Content-Range".into()))?;
            let known = self.identity.as_ref().and_then(|identity| identity.total);
            if !resuming || start != self.written || (known.is_some() && known != total) {
                return Err(Error::Malformed("unexpected Content-Range".into()));
            }
            self.announce();
            return self.receive(response, Vec::new(), start).await;
        }

        // The whole file, from the first byte.
        let content_type = response
            .headers()
            .get("content-type")
            .and_then(|value| value.to_str().ok())
            .map(str::to_owned);
        let identity = Identity::of(response.headers(), response.content_length());
        let mut prefix = Vec::new();
        while prefix.len() < PREFIX_BYTES {
            match idle(response.chunk()).await? {
                Some(chunk) => prefix.extend_from_slice(&chunk),
                None => break,
            }
        }
        check_download_content(content_type.as_deref(), &prefix)?;
        if identity.is_none() || identity != self.identity {
            if self.announced > 0 {
                // A player may already have read the old bytes.
                self.identity = None;
                return Err(Error::Malformed("the file changed on the server".into()));
            }
            self.written = 0;
            self.identity = identity;
            self.describe().await?;
        }
        self.receive(response, prefix, 0).await
    }

    /// Creates the folder and records what the temporary file belongs to.
    async fn describe(&mut self) -> Result<()> {
        if let Some(parent) = self
            .dest
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).await.map_err(io_error)?;
        }
        let info = part_info_path(self.dest);
        // Old bytes must never be paired with the new description.
        remove(&info).await?;
        remove(&self.part).await?;
        if let Some(identity) = &self.identity {
            let text = serde_json::to_vec(identity).unwrap_or_default();
            fs::write(info, text).await.map_err(io_error)?;
        }
        Ok(())
    }

    /// Stores a body whose first byte is at `position` in the file. Bytes that
    /// are already stored are skipped.
    async fn receive(
        &mut self,
        mut response: Response,
        prefix: Vec<u8>,
        mut position: u64,
    ) -> Result<()> {
        self.owns_part = true;
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&self.part)
            .await
            .map_err(io_error)?;
        file.set_len(self.written).await.map_err(io_error)?;
        file.seek(SeekFrom::Start(self.written))
            .await
            .map_err(io_error)?;
        self.store(&mut file, &prefix, &mut position).await?;
        while let Some(chunk) = idle(response.chunk()).await? {
            self.store(&mut file, &chunk, &mut position).await?;
        }
        let total = self.identity.as_ref().and_then(|identity| identity.total);
        if total.is_some_and(|total| total != self.written) {
            return Err(Error::Transport("the response ended early".into()));
        }
        Ok(())
    }

    async fn store(&mut self, file: &mut File, bytes: &[u8], position: &mut u64) -> Result<()> {
        let end = *position + bytes.len() as u64;
        let known = self.written.saturating_sub(*position);
        *position = end;
        let Some(new) = usize::try_from(known)
            .ok()
            .and_then(|known| bytes.get(known..))
            .filter(|new| !new.is_empty())
        else {
            return Ok(());
        };
        file.write_all(new).await.map_err(io_error)?;
        // Only flushed bytes are visible to a concurrent reader.
        file.flush().await.map_err(io_error)?;
        self.written = end;
        self.announce();
        Ok(())
    }

    fn announce(&mut self) {
        self.progress.advance(self.written - self.announced);
        self.announced = self.written;
    }

    async fn complete(&mut self) -> Result<u64> {
        fs::rename(&self.part, self.dest).await.map_err(io_error)?;
        self.owns_part = false;
        self.progress.finish(true);
        let _ = fs::remove_file(part_info_path(self.dest)).await;
        Ok(self.written)
    }
}

/// Start and total length from `bytes START-END/TOTAL`.
fn content_range(headers: &HeaderMap) -> Option<(u64, Option<u64>)> {
    let value = headers.get(CONTENT_RANGE)?.to_str().ok()?;
    let (range, total) = value.strip_prefix("bytes ")?.split_once('/')?;
    let start = range.split_once('-')?.0.trim().parse().ok()?;
    Some((start, total.trim().parse().ok()))
}

async fn idle<T>(step: impl std::future::Future<Output = reqwest::Result<T>>) -> Result<T> {
    let result = tokio::time::timeout(IDLE_TIMEOUT, step)
        .await
        .map_err(|_| {
            Error::Timeout(format!(
                "download idle timeout ({}s without data)",
                IDLE_TIMEOUT.as_secs()
            ))
        })?;
    Ok(result?)
}

async fn remove(path: &Path) -> Result<()> {
    match fs::remove_file(path).await {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(io_error(error)),
        _ => Ok(()),
    }
}

fn io_error(error: std::io::Error) -> Error {
    Error::Io(error.to_string())
}
