//! Shared progress of a file that is still being written.
//!
//! The downloader reports flushed bytes; a player reading the same file waits
//! for them. Only std primitives, so both sides stay independent of each other.

use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};

/// What a reader positioned at some offset may do next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    /// At least one byte past the offset is on disk.
    Ready,
    /// The transfer succeeded and the offset is at its end.
    End,
    /// The transfer failed or was cancelled.
    Failed,
}

#[derive(Debug, Default)]
struct State {
    written: u64,
    /// `Some(true)` after success, `Some(false)` after failure or cancellation.
    outcome: Option<bool>,
}

#[derive(Debug, Default)]
pub struct Transfer {
    state: Mutex<State>,
    changed: Condvar,
}

impl Transfer {
    /// Reports `bytes` more bytes flushed to the file.
    pub fn advance(&self, bytes: u64) {
        self.lock().written += bytes;
        self.changed.notify_all();
    }

    /// Marks the transfer as finished. Only the first outcome counts.
    pub fn finish(&self, success: bool) {
        self.lock().outcome.get_or_insert(success);
        self.changed.notify_all();
    }

    pub fn written(&self) -> u64 {
        self.lock().written
    }

    pub fn is_complete(&self) -> bool {
        self.lock().outcome == Some(true)
    }

    /// True after a failure or cancellation.
    pub fn is_failed(&self) -> bool {
        self.lock().outcome == Some(false)
    }

    /// Blocks until there is data past `offset` or the transfer is over.
    pub fn wait_past(&self, offset: u64) -> Availability {
        let state = self
            .changed
            .wait_while(self.lock(), |state| {
                state.written <= offset && state.outcome.is_none()
            })
            .unwrap_or_else(PoisonError::into_inner);
        match state.outcome {
            // A cancelled download must also stop a reader that still has data.
            Some(false) => Availability::Failed,
            _ if state.written > offset => Availability::Ready,
            _ => Availability::End,
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        // Counters stay valid even if another thread panicked while holding the lock.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{sync::Arc, thread, time::Duration};

    #[test]
    fn reader_waits_for_data_then_sees_the_end() {
        let transfer = Arc::new(Transfer::default());
        let writer = Arc::clone(&transfer);
        let thread = thread::spawn(move || {
            thread::sleep(Duration::from_millis(10));
            writer.advance(4);
            thread::sleep(Duration::from_millis(10));
            writer.finish(true);
        });
        assert_eq!(transfer.wait_past(0), Availability::Ready);
        assert_eq!(transfer.wait_past(4), Availability::End);
        assert!(transfer.is_complete());
        thread.join().unwrap();
    }

    #[test]
    fn cancellation_wins_over_buffered_data_and_first_outcome_sticks() {
        let transfer = Transfer::default();
        transfer.advance(10);
        transfer.finish(false);
        transfer.finish(true);
        assert_eq!(transfer.wait_past(0), Availability::Failed);
        assert!(transfer.is_failed() && !transfer.is_complete());
    }
}
