//! Writes what a command prints, in a thread of its own: writing into a pipe that nobody reads stands still, and nothing
//! else may stand still with it.

use std::io::{ErrorKind, Write};
use std::sync::mpsc;

use tokio::sync::watch;
use tokio_tungstenite::tungstenite::Bytes;

/// The first byte of a message says which of the two the rest is for.
const STDOUT: u8 = 1;
const STDERR: u8 = 2;

pub struct Printer {
    queue: mpsc::Sender<Bytes>,
    given: usize,
    done: watch::Receiver<Done>,
}

#[derive(Clone, Copy, Default)]
struct Done {
    bytes: usize,
    /// Nothing is written after this.
    failure: Option<ErrorKind>,
}

impl Printer {
    pub fn new(mut out: impl Write + Send + 'static, mut err: impl Write + Send + 'static) -> Self {
        let (queue, waiting) = mpsc::channel::<Bytes>();
        let (told, done) = watch::channel(Done::default());
        std::thread::spawn(move || {
            for piece in waiting {
                let failure = match piece.split_first() {
                    Some((&STDOUT, text)) => out.write_all(text).and_then(|()| out.flush()).err().map(|e| e.kind()),
                    Some((&STDERR, text)) => {
                        // Without it the command goes on, as it would in a shell.
                        let _ = err.write_all(text).and_then(|()| err.flush());
                        None
                    }
                    _ => None,
                };
                told.send_modify(|done| {
                    done.bytes += piece.len();
                    done.failure = failure;
                });
                if failure.is_some() {
                    return;
                }
            }
        });
        Self { queue, given: 0, done }
    }

    pub fn print(&mut self, piece: Bytes) {
        self.given += piece.len();
        // When the thread has ended, `failure` says so.
        let _ = self.queue.send(piece);
    }

    /// How many bytes are not written yet.
    pub fn held(&self) -> usize {
        self.given - self.done.borrow().bytes
    }

    pub fn failure(&self) -> Option<ErrorKind> {
        self.done.borrow().failure
    }

    /// Returns when something has been written, or cannot be. Only while something is held.
    pub async fn moved(&mut self) {
        let _ = self.done.changed().await;
    }

    /// Returns when everything has been written, or cannot be.
    pub async fn rest(&mut self) {
        while self.held() > 0 && self.failure().is_none() {
            self.moved().await;
        }
    }
}
