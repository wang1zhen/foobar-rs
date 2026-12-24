//! Playback queue and transport state.
//!
//! The queue knows track order, repeat mode and an optional shuffled play order;
//! the audio thread is driven by the state transitions exposed here. Shuffle
//! never reorders [`Queue::tracks`], so turning it off resumes list order.

use std::hash::{BuildHasher, Hasher, RandomState};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::track::Track;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlaybackStatus {
    #[default]
    Stopped,
    Playing,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RepeatMode {
    #[default]
    Off,
    All,
    One,
}

/// Ordered track list plus the selected position and repeat mode.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
pub struct Queue {
    tracks: Vec<Track>,
    #[serde(default)]
    current: Option<usize>,
    #[serde(default)]
    repeat: RepeatMode,
    #[serde(default)]
    shuffle: bool,
    /// Permutation of track indices; only meaningful while `shuffle` is on.
    #[serde(skip)]
    order: Vec<usize>,
}

impl Queue {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn tracks(&self) -> &[Track] {
        &self.tracks
    }

    pub fn len(&self) -> usize {
        self.tracks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty()
    }

    pub fn repeat(&self) -> RepeatMode {
        self.repeat
    }

    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.repeat = repeat;
    }

    pub fn shuffle(&self) -> bool {
        self.shuffle
    }

    /// Turning shuffle on keeps the current track and randomises what follows.
    pub fn set_shuffle(&mut self, shuffle: bool) {
        if self.shuffle != shuffle {
            self.shuffle = shuffle;
            self.reshuffle(self.current_index());
        }
    }

    /// Up to `limit` tracks that play after the current one, in play order.
    /// With shuffle the list ends with this pass, because wrapping reshuffles.
    pub fn upcoming(&self, limit: usize) -> Vec<&Track> {
        let len = self.tracks.len();
        let Some(slot) = self.current_index().and_then(|index| self.slot_of(index)) else {
            return Vec::new();
        };
        let wraps = self.repeat == RepeatMode::All && !self.shuffle;
        let available = if wraps { len - 1 } else { len - 1 - slot };
        (1..=available.min(limit))
            .map(|offset| &self.tracks[self.track_at((slot + offset) % len)])
            .collect()
    }

    /// Position of a track index in play order.
    fn slot_of(&self, index: usize) -> Option<usize> {
        if self.shuffle && self.order.len() == self.tracks.len() {
            self.order.iter().position(|&item| item == index)
        } else {
            Some(index)
        }
    }

    fn track_at(&self, slot: usize) -> usize {
        if self.shuffle && self.order.len() == self.tracks.len() {
            self.order[slot]
        } else {
            slot
        }
    }

    /// Rebuilds the shuffled order, with `first` (if any) leading it.
    fn reshuffle(&mut self, first: Option<usize>) {
        self.order.clear();
        if !self.shuffle {
            return;
        }
        self.order.extend(0..self.tracks.len());
        for upper in (1..self.order.len()).rev() {
            // A fresh RandomState is randomly keyed: enough entropy for shuffling.
            let random = RandomState::new().build_hasher().finish();
            self.order
                .swap(upper, (random % (upper as u64 + 1)) as usize);
        }
        if let Some(slot) = first.and_then(|index| self.slot_of(index)) {
            self.order.swap(0, slot);
        }
    }

    /// Deserialized queues carry no order; build it lazily.
    fn ensure_order(&mut self) {
        if self.shuffle && self.order.len() != self.tracks.len() {
            self.reshuffle(self.current_index());
        }
    }

    /// Replaces the list and selects the first track, if any.
    pub fn set_tracks(&mut self, tracks: Vec<Track>) {
        self.current = (!tracks.is_empty()).then_some(0);
        self.tracks = tracks;
        self.reshuffle(self.current);
    }

    pub fn current_index(&self) -> Option<usize> {
        self.current.filter(|&index| index < self.tracks.len())
    }

    pub fn current_track(&self) -> Option<&Track> {
        self.current_index().map(|index| &self.tracks[index])
    }

    /// Selects an in-range index. Out-of-range indices leave the queue untouched.
    pub fn select(&mut self, index: usize) -> Option<&Track> {
        if index >= self.tracks.len() {
            return None;
        }
        // Picking a track starts a new shuffled pass from it.
        if self.shuffle && self.current != Some(index) {
            self.reshuffle(Some(index));
        }
        self.current = Some(index);
        self.current_track()
    }

    /// Advances the selection.
    ///
    /// `auto` is true when the current track ended by itself. With [`RepeatMode::One`]
    /// that restarts the current track; a manual `next` still advances, and at the
    /// last track it stops unless repeat is [`RepeatMode::All`].
    // API name is fixed by the transport contract; it is not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self, auto: bool) -> Option<&Track> {
        self.advance(auto)?;
        self.current_track()
    }

    /// Moves to the previous track. On the first track this restarts that track,
    /// wrapping to the last one only with [`RepeatMode::All`].
    pub fn previous(&mut self) -> Option<&Track> {
        if self.tracks.is_empty() {
            self.current = None;
            return None;
        }

        self.ensure_order();
        let slot = self.current_index().and_then(|index| self.slot_of(index));
        let slot = match slot {
            Some(0) if self.repeat == RepeatMode::All => self.tracks.len() - 1,
            Some(0) | None => 0,
            Some(slot) => slot - 1,
        };
        self.current = Some(self.track_at(slot));
        self.current_track()
    }

    /// Handles a natural end of the current track, honouring the repeat mode.
    /// Returns `None` when playback should stop (repeat off, last track).
    pub fn on_ended(&mut self) -> Option<&Track> {
        if self.repeat == RepeatMode::One && self.current_track().is_some() {
            return self.current_track();
        }
        self.advance(true)?;
        self.current_track()
    }

    /// Track that [`Self::on_ended`] will select, for preloading. `None` when
    /// playback stops, or when a new shuffled pass has yet to be drawn.
    pub fn peek_after_end(&self) -> Option<&Track> {
        if self.repeat == RepeatMode::One {
            return self.current_track();
        }
        if self.repeat == RepeatMode::All && self.tracks.len() == 1 {
            return self.current_track();
        }
        self.upcoming(1).first().copied()
    }

    fn advance(&mut self, auto: bool) -> Option<usize> {
        if self.tracks.is_empty() {
            self.current = None;
            return None;
        }

        let Some(index) = self.current_index() else {
            self.current = Some(0);
            return self.current;
        };

        if auto && self.repeat == RepeatMode::One {
            return self.current;
        }

        self.ensure_order();
        let slot = self.slot_of(index).unwrap_or(index);
        self.current = if slot + 1 < self.tracks.len() {
            Some(self.track_at(slot + 1))
        } else if self.repeat == RepeatMode::All {
            self.reshuffle(None);
            // A new pass must not start with the track that just ended.
            if self.shuffle && self.order.len() > 1 && self.order[0] == index {
                self.order.swap(0, 1);
            }
            Some(self.track_at(0))
        } else {
            return None;
        };
        self.current
    }
}

/// Transport state around a [`Queue`]. Volume is 0..=1; position is clamped to
/// the selected track's duration when that duration is known.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlaybackState {
    queue: Queue,
    status: PlaybackStatus,
    position: Duration,
    duration: Option<Duration>,
    volume: f32,
}

impl Default for PlaybackState {
    fn default() -> Self {
        Self {
            queue: Queue::default(),
            status: PlaybackStatus::Stopped,
            position: Duration::ZERO,
            duration: None,
            volume: 1.0,
        }
    }
}

impl PlaybackState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn queue(&self) -> &Queue {
        &self.queue
    }

    pub fn status(&self) -> PlaybackStatus {
        self.status
    }

    pub fn position(&self) -> Duration {
        self.position
    }

    pub fn duration(&self) -> Option<Duration> {
        self.duration
    }

    pub fn volume(&self) -> f32 {
        self.volume
    }

    /// Replaces the queue and stops playback at position zero.
    pub fn set_tracks(&mut self, tracks: Vec<Track>) {
        self.queue.set_tracks(tracks);
        self.status = PlaybackStatus::Stopped;
        self.sync_current();
    }

    pub fn set_repeat(&mut self, repeat: RepeatMode) {
        self.queue.set_repeat(repeat);
    }

    pub fn set_shuffle(&mut self, shuffle: bool) {
        self.queue.set_shuffle(shuffle);
    }

    /// Selects a track without changing the transport status.
    pub fn select(&mut self, index: usize) -> bool {
        if self.queue.select(index).is_none() {
            return false;
        }
        self.sync_current();
        true
    }

    /// Selects a track and starts playing it.
    pub fn play_index(&mut self, index: usize) -> bool {
        if !self.select(index) {
            return false;
        }
        self.status = PlaybackStatus::Playing;
        true
    }

    /// Toggles between [`PlaybackStatus::Playing`] and [`PlaybackStatus::Paused`].
    /// A stopped player stays stopped; use [`Self::play_index`] or [`Self::resume`].
    pub fn toggle_pause(&mut self) {
        self.status = match self.status {
            PlaybackStatus::Playing => PlaybackStatus::Paused,
            PlaybackStatus::Paused => PlaybackStatus::Playing,
            PlaybackStatus::Stopped => PlaybackStatus::Stopped,
        };
    }

    pub fn pause(&mut self) {
        if self.status == PlaybackStatus::Playing {
            self.status = PlaybackStatus::Paused;
        }
    }

    /// Resumes from pause, or starts the selected track from its current position
    /// if playback was stopped.
    pub fn resume(&mut self) {
        if self.queue.current_track().is_some() {
            self.status = PlaybackStatus::Playing;
        }
    }

    /// Stops playback and rewinds to the start of the selected track.
    pub fn stop(&mut self) {
        self.status = PlaybackStatus::Stopped;
        self.position = Duration::ZERO;
    }

    /// Seeks within the current track, clamped to its duration when known.
    /// Returns the resulting position.
    pub fn seek(&mut self, position: Duration) -> Duration {
        self.position = match self.duration {
            Some(duration) => position.min(duration),
            None => position,
        };
        self.position
    }

    /// Sets the volume, clamped to 0..=1. NaN is ignored.
    pub fn set_volume(&mut self, volume: f32) {
        if !volume.is_nan() {
            self.volume = volume.clamp(0.0, 1.0);
        }
    }

    /// Advances to the next track and resets the position. Stops if there is none.
    // API name is fixed by the transport contract; it is not an Iterator.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Option<&Track> {
        if self.queue.next(false).is_none() {
            self.stop();
            return None;
        }
        self.sync_current();
        self.queue.current_track()
    }

    /// Moves to the previous track and resets the position.
    pub fn previous(&mut self) -> Option<&Track> {
        if self.queue.previous().is_none() {
            self.stop();
            return None;
        }
        self.sync_current();
        self.queue.current_track()
    }

    /// Applies the queue's end-of-track policy. Stops playback when the queue
    /// reports that nothing follows.
    pub fn on_ended(&mut self) -> Option<&Track> {
        if self.queue.on_ended().is_none() {
            self.stop();
            return None;
        }
        self.sync_current();
        self.queue.current_track()
    }

    pub fn snapshot(&self) -> PlaybackSnapshot {
        PlaybackSnapshot {
            track: self.queue.current_track().cloned(),
            status: self.status,
            position: self.position,
            duration: self.duration,
            volume: self.volume,
        }
    }

    fn sync_current(&mut self) {
        self.position = Duration::ZERO;
        self.duration = self.queue.current_track().and_then(|track| track.duration);
    }
}

/// Point-in-time view for the UI; cheap to clone and stable while the state moves on.
#[derive(Debug, Clone, PartialEq)]
pub struct PlaybackSnapshot {
    pub track: Option<Track>,
    pub status: PlaybackStatus,
    pub position: Duration,
    pub duration: Option<Duration>,
    pub volume: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{MediaLocation, TrackId};

    fn track(id: &str, duration: Option<Duration>) -> Track {
        Track {
            id: TrackId::new(id),
            location: MediaLocation::Local {
                segment: None,
                path: format!("/music/{id}.flac").into(),
            },
            title: id.to_owned(),
            artist: None,
            album: None,
            duration,
        }
    }

    fn queue(len: usize) -> Queue {
        let mut queue = Queue::new();
        queue.set_tracks((0..len).map(|i| track(&i.to_string(), None)).collect());
        queue
    }

    fn ids(queue: &Queue) -> Option<&str> {
        queue.current_track().map(|track| track.id.as_str())
    }

    #[test]
    fn shuffle_plays_every_track_once_and_previous_retraces() {
        let mut queue = queue(20);
        queue.select(7);
        queue.set_shuffle(true);
        assert_eq!(ids(&queue), Some("7"), "turning shuffle on keeps the track");

        let upcoming: Vec<String> = queue
            .upcoming(100)
            .iter()
            .map(|track| track.id.as_str().to_owned())
            .collect();
        let mut played = vec!["7".to_owned()];
        while let Some(track) = queue.next(true) {
            played.push(track.id.as_str().to_owned());
        }
        assert_eq!(played[1..], upcoming[..], "upcoming matches play order");
        let mut sorted: Vec<usize> = played.iter().map(|id| id.parse().unwrap()).collect();
        sorted.sort_unstable();
        assert_eq!(sorted, (0..20).collect::<Vec<_>>());

        assert_eq!(
            queue.previous().map(|track| track.id.as_str().to_owned()),
            Some(played[18].clone())
        );
        assert_eq!(
            queue.tracks()[3].id.as_str(),
            "3",
            "list order is untouched"
        );
        queue.set_shuffle(false);
        queue.select(3);
        assert_eq!(queue.next(false).unwrap().id.as_str(), "4");
    }

    #[test]
    fn shuffle_repeat_all_never_repeats_across_the_wrap() {
        for _ in 0..50 {
            let mut queue = queue(3);
            queue.set_shuffle(true);
            queue.set_repeat(RepeatMode::All);
            let mut last = ids(&queue).unwrap().to_owned();
            for _ in 0..9 {
                let next = queue.next(true).unwrap().id.as_str().to_owned();
                assert_ne!(next, last);
                last = next;
            }
        }
    }

    #[test]
    fn upcoming_respects_repeat_and_empty_queue() {
        let mut queue = queue(3);
        queue.select(1);
        let names = |queue: &Queue| -> Vec<String> {
            queue
                .upcoming(5)
                .iter()
                .map(|track| track.id.as_str().to_owned())
                .collect()
        };
        assert_eq!(names(&queue), ["2"]);
        queue.set_repeat(RepeatMode::All);
        assert_eq!(names(&queue), ["2", "0"]);
        assert!(Queue::new().upcoming(5).is_empty());
    }

    #[test]
    fn deserialized_shuffle_queue_rebuilds_its_order() {
        let mut queue = queue(4);
        queue.set_shuffle(true);
        let json = serde_json::to_string(&queue).unwrap();
        let mut restored: Queue = serde_json::from_str(&json).unwrap();
        let mut count = 1;
        while restored.next(true).is_some() {
            count += 1;
        }
        assert_eq!(count, 4);
    }

    #[test]
    fn empty_queue_is_safe() {
        let mut queue = Queue::new();
        assert!(queue.is_empty());
        assert_eq!(queue.len(), 0);
        assert_eq!(queue.current_track(), None);
        assert_eq!(queue.next(false), None);
        assert_eq!(queue.next(true), None);
        assert_eq!(queue.previous(), None);
        assert_eq!(queue.on_ended(), None);
        assert_eq!(queue.select(0), None);

        let mut state = PlaybackState::new();
        assert!(!state.play_index(0));
        assert_eq!(state.next(), None);
        assert_eq!(state.previous(), None);
        assert_eq!(state.on_ended(), None);
        state.toggle_pause();
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        state.resume();
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert_eq!(state.snapshot().track, None);
    }

    #[test]
    fn set_tracks_selects_the_first_track() {
        let mut queue = queue(3);

        assert_eq!(queue.current_index(), Some(0));
        assert_eq!(ids(&queue), Some("0"));
        assert_eq!(queue.select(2).map(|track| track.id.as_str()), Some("2"));
        assert_eq!(queue.current_index(), Some(2));
        assert_eq!(queue.select(3), None);
        assert_eq!(queue.current_index(), Some(2));
    }

    #[test]
    fn next_with_repeat_off_stops_at_the_end() {
        let mut queue = queue(2);

        assert_eq!(queue.next(false).map(|track| track.id.as_str()), Some("1"));
        assert_eq!(queue.next(false), None);
        assert_eq!(ids(&queue), Some("1"));
    }

    #[test]
    fn next_with_repeat_all_wraps() {
        let mut queue = queue(2);
        queue.set_repeat(RepeatMode::All);

        assert_eq!(queue.next(false).map(|track| track.id.as_str()), Some("1"));
        assert_eq!(queue.next(false).map(|track| track.id.as_str()), Some("0"));
    }

    #[test]
    fn repeat_one_stays_on_auto_but_manual_next_advances() {
        let mut queue = queue(3);
        queue.set_repeat(RepeatMode::One);
        queue.select(1);

        assert_eq!(queue.next(true).map(|track| track.id.as_str()), Some("1"));
        assert_eq!(queue.next(false).map(|track| track.id.as_str()), Some("2"));
    }

    #[test]
    fn on_ended_follows_repeat_mode() {
        let mut queue = queue(2);
        queue.select(1);

        assert_eq!(queue.on_ended(), None);
        assert_eq!(ids(&queue), Some("1"));

        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.on_ended().map(|track| track.id.as_str()), Some("0"));

        queue.set_repeat(RepeatMode::One);
        assert_eq!(queue.on_ended().map(|track| track.id.as_str()), Some("0"));
        assert_eq!(queue.current_index(), Some(0));
    }

    #[test]
    fn previous_handles_first_track_and_wrap() {
        let mut queue = queue(3);
        queue.select(1);

        assert_eq!(queue.previous().map(|track| track.id.as_str()), Some("0"));
        assert_eq!(queue.previous().map(|track| track.id.as_str()), Some("0"));

        queue.set_repeat(RepeatMode::All);
        assert_eq!(queue.previous().map(|track| track.id.as_str()), Some("2"));
    }

    #[test]
    fn transport_transitions_and_position_reset() {
        let mut state = PlaybackState::new();
        state.set_tracks(vec![
            track("a", Some(Duration::from_secs(10))),
            track("b", None),
        ]);

        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert!(state.play_index(0));
        assert_eq!(state.status(), PlaybackStatus::Playing);
        assert_eq!(state.duration(), Some(Duration::from_secs(10)));

        state.seek(Duration::from_secs(3));
        state.toggle_pause();
        assert_eq!(state.status(), PlaybackStatus::Paused);
        assert_eq!(state.position(), Duration::from_secs(3));

        state.pause();
        assert_eq!(state.status(), PlaybackStatus::Paused);
        state.resume();
        assert_eq!(state.status(), PlaybackStatus::Playing);

        assert_eq!(state.next().map(|track| track.id.as_str()), Some("b"));
        assert_eq!(state.position(), Duration::ZERO);
        assert_eq!(state.duration(), None);

        state.next();
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert_eq!(
            state.snapshot().track.map(|track| track.title),
            Some("b".into())
        );
    }

    #[test]
    fn on_ended_resets_position_and_stops_without_next() {
        let mut state = PlaybackState::new();
        state.set_tracks(vec![track("a", Some(Duration::from_secs(5)))]);
        state.play_index(0);
        state.seek(Duration::from_secs(4));

        assert_eq!(state.on_ended(), None);
        assert_eq!(state.status(), PlaybackStatus::Stopped);
        assert_eq!(state.position(), Duration::ZERO);

        state.play_index(0);
        state.set_repeat(RepeatMode::One);
        state.seek(Duration::from_secs(4));
        assert_eq!(state.on_ended().map(|track| track.id.as_str()), Some("a"));
        assert_eq!(state.status(), PlaybackStatus::Playing);
        assert_eq!(state.position(), Duration::ZERO);
    }

    #[test]
    fn seek_and_volume_are_clamped() {
        let mut state = PlaybackState::new();
        state.set_tracks(vec![track("a", Some(Duration::from_secs(5)))]);

        assert_eq!(state.seek(Duration::from_secs(9)), Duration::from_secs(5));
        assert_eq!(state.position(), Duration::from_secs(5));
        assert_eq!(state.seek(Duration::from_secs(1)), Duration::from_secs(1));

        state.set_volume(-1.0);
        assert_eq!(state.volume(), 0.0);
        state.set_volume(2.0);
        assert_eq!(state.volume(), 1.0);
        state.set_volume(0.25);
        assert_eq!(state.volume(), 0.25);
        state.set_volume(f32::NAN);
        assert_eq!(state.volume(), 0.25);
    }

    #[test]
    fn unknown_duration_does_not_clamp_seek() {
        let mut state = PlaybackState::new();
        state.set_tracks(vec![track("stream", None)]);

        assert_eq!(state.seek(Duration::from_secs(60)), Duration::from_secs(60));
    }

    #[test]
    fn snapshot_captures_transport_state() {
        let mut state = PlaybackState::new();
        state.set_tracks(vec![track("a", Some(Duration::from_secs(5)))]);
        state.play_index(0);
        state.seek(Duration::from_secs(2));
        state.set_volume(0.5);

        let snapshot = state.snapshot();
        assert_eq!(snapshot.track.unwrap().id.as_str(), "a");
        assert_eq!(snapshot.status, PlaybackStatus::Playing);
        assert_eq!(snapshot.position, Duration::from_secs(2));
        assert_eq!(snapshot.duration, Some(Duration::from_secs(5)));
        assert_eq!(snapshot.volume, 0.5);

        state.stop();
        assert_eq!(
            snapshot.status,
            PlaybackStatus::Playing,
            "snapshot is a copy"
        );
    }

    #[test]
    fn peek_matches_what_the_end_of_a_track_selects() {
        for repeat in [RepeatMode::Off, RepeatMode::All, RepeatMode::One] {
            for shuffle in [false, true] {
                for len in 1..4 {
                    let mut queue = queue(len);
                    queue.set_repeat(repeat);
                    queue.set_shuffle(shuffle);
                    for _ in 0..6 {
                        let peeked = queue.peek_after_end().cloned();
                        let wraps = queue.upcoming(1).is_empty();
                        let next = queue.on_ended().cloned();
                        if peeked.is_some() {
                            assert_eq!(peeked, next);
                        } else {
                            assert!(next.is_none() || (shuffle && wraps));
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn queue_round_trips_through_json() {
        let mut queue = queue(2);
        queue.set_repeat(RepeatMode::All);
        queue.select(1);

        let json = serde_json::to_string(&queue).unwrap();
        assert_eq!(serde_json::from_str::<Queue>(&json).unwrap(), queue);
    }
}
