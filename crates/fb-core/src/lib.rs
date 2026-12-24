//! Domain model for foobar-rs: track identity, media locations, the declarative
//! layout tree, and the playback queue/transport state shared by the app and UI.
//! Audio decoding and the library live in their own crates.

pub mod config;
pub mod layout;
pub mod lyrics;
pub mod playback;
pub mod spectrum;
pub mod title_format;
pub mod track;
pub mod transfer;

pub use config::{AppConfig, CONFIG_VERSION};
pub use layout::{
    LAYOUT_VERSION, Layout, LayoutError, LayoutNode, MAX_LAYOUT_DEPTH, MAX_LAYOUT_PANELS,
    MAX_SPLIT_RATIO, MIN_SPLIT_RATIO, Panel, PanelKind, SplitAxis,
};
pub use lyrics::{LyricLine, current_line, parse_lyrics};
pub use playback::{PlaybackSnapshot, PlaybackState, PlaybackStatus, Queue, RepeatMode};
pub use spectrum::spectrum;
pub use title_format::{FieldLookup, FieldMap, FormatError, format, validate};
pub use track::{MediaLocation, Segment, Track, TrackId};
pub use transfer::{Availability, Transfer};
