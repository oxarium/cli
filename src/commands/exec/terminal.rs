//! The terminal that this program runs in, lent to a program somewhere else.

use serde::Serialize;

pub use here::{HERE, Raw, Window, size};

/// How large a terminal is, in characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

#[cfg(unix)]
mod here {
    use std::io::{self, stdin, stdout};

    use rustix::termios::{OptionalActions, Termios, tcgetattr, tcgetwinsize, tcsetattr};
    use tokio::signal::unix::{Signal, SignalKind, signal};

    use super::Size;

    /// Whether this system's terminals can be lent.
    pub const HERE: bool = true;

    /// `None` when it does not say, or says that it has no lines.
    pub fn size() -> Option<Size> {
        let size = tcgetwinsize(stdout()).ok()?;
        (size.ws_col > 0 && size.ws_row > 0).then_some(Size { cols: size.ws_col, rows: size.ws_row })
    }

    /// Each key goes out as it is pressed, Ctrl-C too. When this is dropped the terminal is as it was before.
    pub struct Raw(Termios);

    impl Raw {
        pub fn new() -> io::Result<Self> {
            let before = tcgetattr(stdin())?;
            let mut raw = before.clone();
            raw.make_raw();
            tcsetattr(stdin(), OptionalActions::Now, &raw)?;
            Ok(Self(before))
        }
    }

    impl Drop for Raw {
        fn drop(&mut self) {
            let _ = tcsetattr(stdin(), OptionalActions::Now, &self.0);
        }
    }

    /// Hears when the size changes.
    pub struct Window(Option<Signal>);

    impl Window {
        /// `terminal`: whether there is one. Without it nothing is ever heard.
        pub fn new(terminal: bool) -> io::Result<Self> {
            Ok(Self(if terminal { Some(signal(SignalKind::window_change())?) } else { None }))
        }

        pub async fn changed(&mut self) -> Size {
            if let Some(changes) = &mut self.0 {
                while changes.recv().await.is_some() {
                    if let Some(size) = size() {
                        return size;
                    }
                }
            }
            std::future::pending().await
        }
    }
}

#[cfg(not(unix))]
mod here {
    use std::io;

    use super::Size;

    pub const HERE: bool = false;

    pub fn size() -> Option<Size> {
        None
    }

    pub struct Raw;

    impl Raw {
        pub fn new() -> io::Result<Self> {
            Err(io::ErrorKind::Unsupported.into())
        }
    }

    pub struct Window;

    impl Window {
        pub fn new(_terminal: bool) -> io::Result<Self> {
            Ok(Self)
        }

        pub async fn changed(&mut self) -> Size {
            std::future::pending().await
        }
    }
}
