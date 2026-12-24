//! Minimal Navidrome / OpenSubsonic client.
//!
//! M2a scope: authentication, capability probing, album browsing (`getAlbumList2`
//! / `getAlbum`), search, stream URLs and scrobble plumbing, plus a background
//! worker for the synchronous UI.
//!
//! The worker downloads whole tracks to a cache file, reporting progress through
//! [`fb_core::Transfer`] so playback can start while the file grows. Downloads run
//! next to browsing requests and can be cancelled. Every worker event echoes a
//! caller `session` and failures carry the attempted operation; downloads and
//! scrobbles also echo a caller `request` generation so stale replies for the
//! same track can be ignored. Downloads have a 30-second idle timeout and no
//! overall time limit; interrupted downloads start over. Credentials never
//! appear in `Display` output; URLs are redacted before logging.

mod auth;
mod client;
mod download;
mod error;
mod model;
mod worker;

pub use auth::{Auth, NavidromeConfig};
pub use client::{NavidromeClient, StreamOptions, StreamProbe, StreamUrl};
pub use download::{part_info_path, part_path};
pub use error::{code_description, Error, Result, SubsonicError};
pub use model::{
    Album, AlbumDetail, AlbumList2, AlbumWithSongs, Artist, Extensions, OpenSubsonicExtension,
    SearchQuery, SearchResult3, ServerInfo, Song,
};
pub use worker::{RemoteCommand, RemoteEvent, RemoteHandle, RemoteOperation};
