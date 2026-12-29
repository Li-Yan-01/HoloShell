//! Terminal output on its way to the screen.
//!
//! The source is always read, never held back: a pause would stall the whole
//! SSH connection the terminal shares with everything else. Instead the screen
//! is only handed as much as it keeps up with, and of what waits meanwhile the
//! newest part is kept. That is far more than the terminal's scrollback holds,
//! so what is skipped would have scrolled away anyway.

use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::Notify;

/// Most sent in one message.
const BATCH: usize = 64 * 1024;
/// Sent but not yet shown, beyond which nothing more is sent.
const WINDOW: usize = 4 * BATCH;
/// Most kept waiting.
const BACKLOG: usize = 4 * 1024 * 1024;
/// Output arrives in many small pieces: while it keeps coming, what follows
/// within this goes in the same message.
const GAP: Duration = Duration::from_millis(3);
/// Output after this long a silence is sent without waiting for more.
const QUIET: Duration = Duration::from_millis(20);

#[derive(Default)]
struct State {
    waiting: Vec<u8>,
    unshown: usize,
    skipped: usize,
    /// The source has ended.
    closed: bool,
    /// Nobody is there to show anything.
    abandoned: bool,
    sent_at: Option<Instant>,
}

#[derive(Default)]
pub struct Outbox {
    state: Mutex<State>,
    changed: Notify,
}

impl Outbox {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn change(&self, change: impl FnOnce(&mut State)) {
        change(&mut self.state());
        // Stored if nobody is waiting yet, so no change is missed.
        self.changed.notify_one();
    }

    /// Adds output of the source. Never waits.
    pub fn push(&self, data: &[u8]) {
        self.change(|state| {
            if state.abandoned {
                return;
            }
            state.waiting.extend_from_slice(data);
            // Trimmed by half at a time, so that the rest is not moved for
            // every piece that arrives.
            if state.waiting.len() > BACKLOG {
                let from = state.waiting.len() - BACKLOG / 2;
                // At a new line, not in the middle of a character or a code.
                let cut = state.waiting[from..]
                    .iter()
                    .position(|&b| b == b'\n')
                    .map_or(from, |at| from + at + 1);
                state.waiting.drain(..cut);
                state.skipped += cut;
            }
        });
    }

    /// The source has ended; what waits is still delivered.
    pub fn close(&self) {
        self.change(|state| state.closed = true);
    }

    /// The terminal is gone.
    pub fn abandon(&self) {
        self.change(|state| {
            state.abandoned = true;
            state.waiting = Vec::new();
        });
    }

    /// The screen has taken in `bytes` of what was sent.
    pub fn shown(&self, bytes: usize) {
        self.change(|state| state.unshown = state.unshown.saturating_sub(bytes));
    }

    /// The next message for the screen, or `None` when there will be no more.
    /// For a single consumer.
    pub async fn next(&self) -> Option<Vec<u8>> {
        loop {
            let (ready, gather) = {
                let state = self.state();
                if state.abandoned || (state.closed && state.waiting.is_empty()) {
                    return None;
                }
                let ready = !state.waiting.is_empty() && state.unshown < WINDOW;
                let streaming = state.sent_at.is_some_and(|at| at.elapsed() < QUIET);
                let gather = streaming && !state.closed && state.waiting.len() < BATCH;
                (ready, gather)
            };
            if !ready {
                self.changed.notified().await;
                continue;
            }
            if gather {
                while self.state().waiting.len() < BATCH {
                    if tokio::time::timeout(GAP, self.changed.notified())
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
            }
            let mut state = self.state();
            if state.abandoned {
                return None;
            }
            let length = state.waiting.len().min(BATCH);
            let mut batch: Vec<u8> = state.waiting.drain(..length).collect();
            state.unshown += length;
            state.sent_at = Some(Instant::now());
            let skipped = std::mem::take(&mut state.skipped);
            if skipped > 0 {
                // Counted as shown like the rest: the screen reports its size.
                let note = format!(
                    "\x1b[0m\r\n\x1b[90m[输出过快，跳过了 {:.1} MB]\x1b[0m\r\n",
                    skipped as f64 / 1e6
                );
                state.unshown += note.len();
                batch.splice(0..0, note.into_bytes());
            }
            return Some(batch);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    async fn soon(outbox: &Outbox) -> Option<Option<Vec<u8>>> {
        tokio::time::timeout(Duration::from_millis(100), outbox.next())
            .await
            .ok()
    }

    #[tokio::test]
    async fn waits_until_the_screen_keeps_up() {
        let outbox = Outbox::default();
        outbox.push(&vec![b'a'; WINDOW + BATCH]);
        let mut sent = 0;
        while let Some(Some(batch)) = soon(&outbox).await {
            assert!(batch.len() <= BATCH);
            sent += batch.len();
        }
        assert_eq!(sent, WINDOW);
        outbox.shown(BATCH);
        assert_eq!(soon(&outbox).await.unwrap().unwrap().len(), BATCH);
    }

    #[tokio::test]
    async fn keeps_the_newest_of_a_flood() {
        let outbox = Outbox::default();
        let mut line = 0;
        while line < 300_000 {
            outbox.push(format!("line {line:06} {}\n", "-".repeat(40)).as_bytes());
            line += 1;
        }
        outbox.close();
        let mut all = Vec::new();
        while let Some(batch) = outbox.next().await {
            outbox.shown(batch.len());
            all.extend(batch);
        }
        assert!(all.len() <= BACKLOG + 200, "{}", all.len());
        let text = String::from_utf8(all).unwrap();
        assert!(text.contains("跳过了"));
        // What follows the note starts on a whole line, and the end is there.
        let after = text.split("]\x1b[0m\r\n").nth(1).unwrap();
        assert!(after.starts_with("line "), "{:?}", &after[..20]);
        assert!(text.ends_with(&format!("line 299999 {}\n", "-".repeat(40))));
    }

    #[tokio::test]
    async fn joins_small_pieces_that_keep_coming() {
        let outbox = Arc::new(Outbox::default());
        let source = outbox.clone();
        let writer = std::thread::spawn(move || {
            for _ in 0..2000 {
                source.push(&[b'x'; 100]);
                std::thread::sleep(Duration::from_micros(50));
            }
            source.close();
        });
        let (mut messages, mut bytes) = (0, 0);
        while let Some(batch) = outbox.next().await {
            outbox.shown(batch.len());
            messages += 1;
            bytes += batch.len();
        }
        writer.join().unwrap();
        assert_eq!(bytes, 200_000);
        assert!(messages < 200, "{messages} messages for 2000 pieces");
    }

    #[tokio::test]
    async fn a_single_reply_goes_at_once_and_ends_with_the_source() {
        let outbox = Arc::new(Outbox::default());
        let waiting = outbox.clone();
        let reader = tokio::spawn(async move { waiting.next().await });
        tokio::task::yield_now().await;
        outbox.push(b"$ ");
        assert_eq!(reader.await.unwrap().unwrap(), b"$ ");
        outbox.push(b"bye");
        outbox.close();
        assert_eq!(outbox.next().await.unwrap(), b"bye");
        assert_eq!(outbox.next().await, None);
    }

    #[tokio::test]
    async fn gives_up_when_the_terminal_is_gone() {
        let outbox = Arc::new(Outbox::default());
        outbox.push(&vec![b'a'; WINDOW * 2]);
        while let Some(Some(_)) = soon(&outbox).await {}
        let waiting = outbox.clone();
        let reader = tokio::spawn(async move { waiting.next().await });
        tokio::task::yield_now().await;
        outbox.abandon();
        assert_eq!(reader.await.unwrap(), None);
    }
}
