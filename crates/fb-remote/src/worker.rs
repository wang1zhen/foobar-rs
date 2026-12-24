//! Background worker for the synchronous UI thread.
//!
//! A dedicated thread owns a current-thread tokio runtime and at most one
//! connected [`NavidromeClient`]. Commands are sent from the UI, events are
//! polled with [`RemoteHandle::try_recv`]. Failures are reported as
//! [`RemoteEvent::Error`]; the worker never panics on server responses and
//! never prints credentials.
//!
//! Browsing commands run one after another. Downloads and cover requests run
//! as separate tasks so they never delay browsing;
//! [`RemoteCommand::CancelDownloads`], a new connection, `Disconnect` and
//! `Shutdown` abort them. Aborted downloads send no event, but their
//! [`Transfer`] reports failure. Every event
//! echoes the `session` of the command that caused it; downloads and scrobbles
//! also echo a caller `request` generation, so replies for the same track can be
//! told apart. A download reconnects after 30 seconds without data and has no
//! overall time limit.

use std::fmt;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use fb_core::{LyricLine, Transfer};
use tokio::sync::mpsc::{self as tokio_mpsc, UnboundedReceiver, UnboundedSender};
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use crate::auth::Auth;
use crate::client::{NavidromeClient, StreamOptions};
use crate::error::{Error, Result};
use crate::model::{Album, SearchQuery, ServerInfo, Song};
use crate::NavidromeConfig;

const NOT_CONNECTED: &str = "未连接";
/// Requested cover edge length in pixels.
const COVER_SIZE: u32 = 320;
const MAX_COVER_REQUESTS: usize = 4;

#[derive(Debug)]
pub enum RemoteCommand {
    Connect {
        session: u64,
        url: String,
        auth: Auth,
    },
    ListAlbums {
        session: u64,
        offset: u32,
        limit: u32,
    },
    Search {
        session: u64,
        query: String,
        limit: u32,
    },
    AlbumTracks {
        session: u64,
        album_id: String,
    },
    Download {
        session: u64,
        request: u64,
        id: String,
        dest: PathBuf,
        format: Option<String>,
        progress: Arc<Transfer>,
    },
    CancelDownloads,
    /// Failures are silent: a missing cover is not worth interrupting anyone.
    CoverArt {
        session: u64,
        id: String,
    },
    /// Runs next to other requests; failures are reported as no lyrics.
    Lyrics {
        session: u64,
        id: String,
    },
    Scrobble {
        session: u64,
        request: u64,
        id: String,
        submission: bool,
        /// Unix milliseconds (OpenSubsonic); passed through unchanged.
        time: Option<u64>,
    },
    Disconnect,
    Shutdown,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteOperation {
    Connect,
    ListAlbums,
    Search,
    AlbumTracks,
    Download {
        request: u64,
        id: String,
    },
    Scrobble {
        request: u64,
        id: String,
        submission: bool,
    },
}

#[derive(Debug)]
pub enum RemoteEvent {
    Connected {
        session: u64,
        server: ServerInfo,
        extensions: Vec<String>,
    },
    Albums {
        session: u64,
        albums: Vec<Album>,
        offset: u32,
        has_more: bool,
    },
    Search {
        session: u64,
        albums: Vec<Album>,
        songs: Vec<Song>,
    },
    AlbumTracks {
        session: u64,
        album_id: String,
        songs: Vec<Song>,
    },
    Downloaded {
        session: u64,
        request: u64,
        id: String,
        path: PathBuf,
        bytes: u64,
    },
    CoverArt {
        session: u64,
        id: String,
        data: Vec<u8>,
    },
    /// Empty when the server has none.
    Lyrics {
        session: u64,
        id: String,
        lines: Vec<LyricLine>,
    },
    Scrobbled {
        session: u64,
        request: u64,
        id: String,
        submission: bool,
    },
    Error {
        session: u64,
        operation: RemoteOperation,
        message: String,
    },
}

/// Cheap, non-blocking handle to the worker thread.
pub struct RemoteHandle {
    commands: UnboundedSender<RemoteCommand>,
    events: Receiver<RemoteEvent>,
    thread: Option<JoinHandle<()>>,
}

impl RemoteHandle {
    pub fn spawn() -> Result<Self> {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|error| Error::Worker(error.to_string()))?;
        let (command_tx, command_rx) = tokio_mpsc::unbounded_channel();
        let (event_tx, event_rx) = mpsc::channel();
        let thread = thread::Builder::new()
            .name("fb-remote".into())
            .spawn(move || runtime.block_on(worker_loop(command_rx, event_tx)))
            .map_err(|error| Error::Worker(error.to_string()))?;
        Ok(Self {
            commands: command_tx,
            events: event_rx,
            thread: Some(thread),
        })
    }

    /// Drops the command if the worker has already stopped.
    pub fn send(&self, command: RemoteCommand) {
        let _ = self.commands.send(command);
    }

    pub fn try_recv(&self) -> Option<RemoteEvent> {
        self.events.try_recv().ok()
    }

    /// Sends `Shutdown` and waits for the worker. Downloads are aborted; a
    /// pending browsing request is bounded by the HTTP timeout.
    pub fn shutdown(&mut self) {
        let _ = self.commands.send(RemoteCommand::Shutdown);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for RemoteHandle {
    fn drop(&mut self) {
        // Do not join here: dropping the handle must not block the UI.
        let _ = self.commands.send(RemoteCommand::Shutdown);
    }
}

async fn worker_loop(mut commands: UnboundedReceiver<RemoteCommand>, events: Sender<RemoteEvent>) {
    let mut client: Option<NavidromeClient> = None;
    // Dropping a set aborts its tasks, so leaving the loop cancels everything.
    let mut downloads = JoinSet::new();
    let mut covers = JoinSet::new();
    let cover_slots = Arc::new(Semaphore::new(MAX_COVER_REQUESTS));

    while let Some(command) = commands.recv().await {
        while downloads.try_join_next().is_some() {}
        while covers.try_join_next().is_some() {}
        let event = match command {
            RemoteCommand::Connect { session, url, auth } => {
                let operation = RemoteOperation::Connect;
                downloads.shutdown().await;
                covers.abort_all();
                match connect(&url, auth).await {
                    Ok((connected, server, extensions)) => {
                        client = Some(connected);
                        RemoteEvent::Connected {
                            session,
                            server,
                            extensions,
                        }
                    }
                    Err(error) => failure(session, operation, &error),
                }
            }
            RemoteCommand::ListAlbums {
                session,
                offset,
                limit,
            } => {
                let operation = RemoteOperation::ListAlbums;
                match &client {
                    Some(client) => match client.album_list2(offset, limit).await {
                        Ok(albums) => RemoteEvent::Albums {
                            session,
                            has_more: albums.len() == limit as usize,
                            albums,
                            offset,
                        },
                        Err(error) => failure(session, operation, &error),
                    },
                    None => not_connected(session, operation),
                }
            }
            RemoteCommand::Search {
                session,
                query,
                limit,
            } => {
                let operation = RemoteOperation::Search;
                match &client {
                    Some(client) => {
                        let mut search = SearchQuery::new(query);
                        search.album_count = Some(limit);
                        search.song_count = Some(limit);
                        match client.search3(&search).await {
                            Ok(results) => RemoteEvent::Search {
                                session,
                                albums: results.albums,
                                songs: results.songs,
                            },
                            Err(error) => failure(session, operation, &error),
                        }
                    }
                    None => not_connected(session, operation),
                }
            }
            RemoteCommand::AlbumTracks { session, album_id } => {
                let operation = RemoteOperation::AlbumTracks;
                match &client {
                    Some(client) => match client.album(&album_id).await {
                        Ok(album) => RemoteEvent::AlbumTracks {
                            session,
                            album_id,
                            songs: album.songs,
                        },
                        Err(error) => failure(session, operation, &error),
                    },
                    None => not_connected(session, operation),
                }
            }
            RemoteCommand::Download {
                session,
                request,
                id,
                dest,
                format,
                progress,
            } => {
                let operation = RemoteOperation::Download {
                    request,
                    id: id.clone(),
                };
                match &client {
                    Some(client) => {
                        let client = client.clone();
                        let events = events.clone();
                        downloads.spawn(async move {
                            let options = StreamOptions {
                                format,
                                ..StreamOptions::default()
                            };
                            let event = match client.download(&id, &options, &dest, &progress).await
                            {
                                Ok(bytes) => RemoteEvent::Downloaded {
                                    session,
                                    request,
                                    id,
                                    path: dest,
                                    bytes,
                                },
                                Err(error) => failure(session, operation, &error),
                            };
                            let _ = events.send(event);
                        });
                        continue;
                    }
                    None => {
                        progress.finish(false);
                        not_connected(session, operation)
                    }
                }
            }
            RemoteCommand::CancelDownloads => {
                // Wait: the next download may continue the same temporary file.
                downloads.shutdown().await;
                continue;
            }
            RemoteCommand::CoverArt { session, id } => {
                if let Some(client) = client.clone() {
                    let events = events.clone();
                    let slots = Arc::clone(&cover_slots);
                    covers.spawn(async move {
                        let Ok(_slot) = slots.acquire().await else {
                            return;
                        };
                        if let Ok(data) = client.cover_art(&id, COVER_SIZE).await {
                            let _ = events.send(RemoteEvent::CoverArt { session, id, data });
                        }
                    });
                }
                continue;
            }
            RemoteCommand::Lyrics { session, id } => {
                let client = client.clone();
                let events = events.clone();
                covers.spawn(async move {
                    let lines = match client {
                        Some(client) => client.lyrics(&id).await.unwrap_or_default(),
                        None => Vec::new(),
                    };
                    let _ = events.send(RemoteEvent::Lyrics { session, id, lines });
                });
                continue;
            }
            RemoteCommand::Scrobble {
                session,
                request,
                id,
                submission,
                time,
            } => {
                let operation = RemoteOperation::Scrobble {
                    request,
                    id: id.clone(),
                    submission,
                };
                match &client {
                    Some(client) => match client.scrobble(&id, submission, time).await {
                        Ok(()) => RemoteEvent::Scrobbled {
                            session,
                            request,
                            id,
                            submission,
                        },
                        Err(error) => failure(session, operation, &error),
                    },
                    None => not_connected(session, operation),
                }
            }
            RemoteCommand::Disconnect => {
                client = None;
                downloads.shutdown().await;
                covers.abort_all();
                continue;
            }
            RemoteCommand::Shutdown => break,
        };

        if events.send(event).is_err() {
            break;
        }
    }
}

async fn connect(url: &str, auth: Auth) -> Result<(NavidromeClient, ServerInfo, Vec<String>)> {
    let config = NavidromeConfig::new(url, auth)?;
    let client = NavidromeClient::new(config)?;
    let server = client.ping().await?;
    let extensions = client.extensions().await?;
    Ok((
        client,
        server,
        extensions.names().map(str::to_string).collect(),
    ))
}

fn failure(session: u64, operation: RemoteOperation, error: impl fmt::Display) -> RemoteEvent {
    RemoteEvent::Error {
        session,
        operation,
        message: error.to_string(),
    }
}

fn not_connected(session: u64, operation: RemoteOperation) -> RemoteEvent {
    failure(session, operation, NOT_CONNECTED)
}
