//! Audio output for foobar-rs.
//!
//! [`worker::AudioHandle`] is the control surface. Tracks are decoded on reader
//! threads, mixed by a deck that joins consecutive tracks sample by sample, and
//! played through a rodio/cpal output device.

mod deck;
pub mod eq;
mod ffmpeg;
pub mod growing;
mod reader;
mod resample;
pub mod stream;
pub mod worker;

pub use deck::SCOPE_SAMPLES;
pub use eq::EqSettings;
pub use growing::GrowingFile;
pub use stream::{HttpStream, StreamError};

#[derive(Debug, thiserror::Error)]
pub enum AudioError {
    #[error("could not open an audio output device: {0}")]
    OutputUnavailable(String),
    #[error("audio worker: {0}")]
    Worker(String),
}
