//! A command or a terminal as a stream (`GET …/terminal`, a WebSocket): what goes in and what comes out, while it runs.
//!
//! ```text
//! stdin ──> keys ──> up ───> API ───> down ──> printer ──> stdout, stderr
//! ```
//!
//! None of them waits for another. A program whose output nobody takes reads no more input either: if `down` waited for
//! `up`, both would stand still for ever.

use std::convert::Infallible;
use std::io::{ErrorKind, Read};
use std::time::Duration;

use futures_util::{Sink, SinkExt, Stream, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::mpsc;
use tokio::time::{sleep, timeout};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{Bytes, Error as WsError, Message};

use super::printer::Printer;
use super::terminal::{self, Raw, Size, Window};
use super::{Asked, verdict};
use crate::api::Client;
use crate::api::exec::{explained, terminal_path};
use crate::error::{ClientCode, Error, Exit, Result};
use crate::output::Output;
use crate::sanitize::display;
use crate::signals::{Signal, Signals};
use crate::socket::{self, Endpoint, Ws};

const SUBPROTOCOL: &str = "oxarium-exec.v1";
/// The largest message, with its first byte, which says that the rest is for the command's stdin.
const PIECE: usize = 32 << 10;
const STDIN: u8 = 0;
/// How long the API's goodbye may take after its last word.
const FAREWELL: Duration = Duration::from_secs(2);
/// What a shell says of a program that wrote into a pipe that nobody reads.
const PIPE_CLOSED: u8 = 141;

/// What `down` puts up with.
#[derive(Clone, Copy)]
struct Limits {
    /// The API sends a ping every 25 s: after this long without anything the connection is gone.
    silence: Duration,
    /// When the output has stood still for this long, the API is asked to pause. It cuts off whoever takes nothing for
    /// five minutes.
    standstill: Duration,
    /// How much may wait to be written before nothing more is taken.
    enough: usize,
    /// The same while the API pauses, for what is still on its way.
    most: usize,
}

const LIMITS: Limits =
    Limits { silence: Duration::from_secs(75), standstill: Duration::from_secs(60), enough: 1 << 20, most: 64 << 20 };

/// How a stream has ended.
#[derive(Debug)]
enum End {
    /// The API's last word.
    Ended {
        exit_code: Option<i64>,
        problem: Option<String>,
    },
    Refused(Error),
    /// Without a last word.
    Lost(String),
    /// What the command prints cannot be written.
    Unwritten(ErrorKind),
    Signal(Signal),
}

/// `terminal`: the name of the place, when the command gets the terminal that this runs in. `input`: whether it gets what
/// comes in here.
pub fn run(out: Output, client: &Client, asked: &Asked, terminal: Option<&str>, input: bool) -> Result<Exit> {
    let path = terminal_path(&asked.environment_id, &asked.service.service_id)?;
    let endpoint = Endpoint::new(client, &path, SUBPROTOCOL)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| Error::io("cannot start the async runtime", &e))?;
    let end = runtime.block_on(talk(out, &endpoint, asked, terminal, input));
    // Not even for a name that is still being looked up.
    runtime.shutdown_background();
    match end? {
        End::Ended { exit_code, problem } => {
            let (exit, error) = verdict(asked, exit_code, problem.as_deref());
            if let Some(error) = error {
                out.error(&error);
            }
            Ok(exit)
        }
        End::Refused(err) => Err(explained(err)),
        End::Lost(why) => Err(Error::client(
            ClientCode::Network,
            format!("the connection was lost ({why}), and the command ends with it"),
        )),
        End::Unwritten(ErrorKind::BrokenPipe) => Ok(Exit::Process(PIPE_CLOSED)),
        End::Unwritten(kind) => {
            Err(Error::client(ClientCode::Io, format!("cannot write what the command prints: {kind}")))
        }
        End::Signal(signal) => Ok(signal.exit()),
    }
}

async fn talk(out: Output, endpoint: &Endpoint, asked: &Asked, terminal: Option<&str>, input: bool) -> Result<End> {
    let mut signals = Signals::new().map_err(|e| Error::io("cannot handle signals", &e))?;
    // Listens before the size is read, so that no change is missed.
    let window = Window::new(terminal.is_some()).map_err(|e| Error::io("cannot handle signals", &e))?;
    let size = terminal.map(|_| terminal::size().unwrap_or(Size { cols: 80, rows: 24 }));
    let start = json!({ "start": {
        "command": if asked.command.is_empty() { None } else { Some(&asked.command) },
        "env": asked.variables,
        "terminal": size,
        "instance_id": asked.instance_id,
    } });
    let ws = tokio::select! {
        begun = begin(endpoint, &start) => match begun? {
            (ws, None) => ws,
            (_, Some(end)) => return Ok(end),
        },
        signal = signals.recv() => return Ok(End::Signal(signal)),
    };

    if let Some(place) = terminal {
        out.note(&format!("Connected to {}.", display(place)));
    }
    let raw = terminal.map(|_| Raw::new()).transpose().map_err(|e| Error::io("cannot set up the terminal", &e))?;
    let mut printer = Printer::new(std::io::stdout(), std::io::stderr());
    let (pause, pauses) = mpsc::unbounded_channel();
    let (mut to_api, mut from_api) = ws.split();
    let mut end = tokio::select! {
        end = down(&mut from_api, &mut printer, &pause, LIMITS) => end,
        never = up(&mut to_api, pauses, keys(input), window) => match never {},
        signal = signals.recv() => End::Signal(signal),
        () = limit(asked.timeout) => End::Ended { exit_code: None, problem: Some("timed_out".to_owned()) },
    };
    if matches!(end, End::Ended { .. }) {
        // After its last word the API says goodbye. When it was not the last word, this does.
        let goodbye = async { while !matches!(from_api.next().await, Some(Ok(Message::Close(_))) | None) {} };
        let _ = timeout(FAREWELL, goodbye).await;
    }
    socket::close(&mut to_api, Some(CloseFrame { code: CloseCode::Away, reason: "".into() })).await;
    if !matches!(end, End::Signal(_)) {
        tokio::select! {
            () = printer.rest() => {}
            signal = signals.recv() => end = End::Signal(signal),
        }
    }
    drop(raw);
    Ok(end)
}

/// Opens the stream and asks for the command. Returns when it runs, or with how it has ended before that.
async fn begin(endpoint: &Endpoint, start: &Value) -> Result<(Ws, Option<End>)> {
    let mut ws = endpoint.open().await.map_err(explained)?;
    // When this does not arrive, the other way says why.
    let _ = timeout(LIMITS.silence, ws.send(word(start))).await;
    let end = loop {
        match said(timeout(LIMITS.silence, ws.next()).await) {
            Said::Started => return Ok((ws, None)),
            Said::End(end) => break end,
            Said::Printed(_) | Said::Nothing => {}
        }
    };
    socket::close(&mut ws, None).await;
    Ok((ws, Some(end)))
}

/// From the API to the printer, until the end.
async fn down(
    api: &mut (impl Stream<Item = Result<Message, WsError>> + Unpin),
    printer: &mut Printer,
    pause: &mpsc::UnboundedSender<bool>,
    limits: Limits,
) -> End {
    let mut paused = false;
    loop {
        if let Some(kind) = printer.failure() {
            return End::Unwritten(kind);
        }
        let held = printer.held();
        if paused && held == 0 {
            paused = false;
            let _ = pause.send(false);
        }
        let full = held >= if paused { limits.most } else { limits.enough };
        let message = tokio::select! {
            // A message that is there counts more than a clock that has gone on while this program slept.
            biased;
            message = timeout(limits.silence, api.next()), if !full => message,
            () = printer.moved(), if held > 0 => continue,
            () = sleep(limits.standstill), if full && !paused => {
                paused = true;
                let _ = pause.send(true);
                continue;
            }
        };
        match said(message) {
            Said::Printed(piece) => printer.print(piece),
            Said::End(end) => return end,
            Said::Started | Said::Nothing => {}
        }
    }
}

/// From here to the API. It has no end of its own: when nothing goes out any more, `down` hears why.
async fn up(
    api: &mut (impl Sink<Message> + Unpin),
    mut pauses: mpsc::UnboundedReceiver<bool>,
    mut keys: mpsc::Receiver<Vec<u8>>,
    mut window: Window,
) -> Infallible {
    let mut paused = false;
    let mut open = true;
    loop {
        let message = tokio::select! {
            biased;
            Some(pause) = pauses.recv() => {
                paused = pause;
                word(&json!({ "pause": pause }))
            }
            size = window.changed() => word(&json!({ "resize": size })),
            // Nothing goes into a program that stands still: the API would end the pause for it.
            piece = keys.recv(), if open && !paused => match piece {
                Some(piece) => Message::binary(piece),
                None => {
                    open = false;
                    word(&json!({ "eof": true }))
                }
            },
        };
        if api.send(message).await.is_err() {
            return std::future::pending().await;
        }
    }
}

/// What comes in here, in messages for the API. A thread reads it, because a file cannot be waited for.
fn keys(input: bool) -> mpsc::Receiver<Vec<u8>> {
    let (keys, pieces) = mpsc::channel(1);
    if input {
        std::thread::spawn(move || {
            let mut stdin = std::io::stdin().lock();
            loop {
                let mut piece = vec![STDIN; PIECE];
                match stdin.read(&mut piece[1..]) {
                    Ok(n @ 1..) => piece.truncate(1 + n),
                    Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                    Ok(_) | Err(_) => return,
                }
                if keys.blocking_send(piece).is_err() {
                    return;
                }
            }
        });
    }
    pieces
}

async fn limit(timeout: Option<Duration>) {
    match timeout {
        Some(timeout) => sleep(timeout).await,
        None => std::future::pending().await,
    }
}

fn word(value: &Value) -> Message {
    Message::text(value.to_string())
}

/// What a message of the API means.
#[derive(Debug)]
enum Said {
    Started,
    /// The first byte says whether to stdout or to stderr.
    Printed(Bytes),
    End(End),
    /// A ping, which is answered while reading, or a word of a newer server.
    Nothing,
}

/// The next message, the end of them, or no message for too long.
fn said(message: Result<Option<Result<Message, WsError>>, tokio::time::error::Elapsed>) -> Said {
    #[derive(Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Word {
        Started {},
        Refused(Value),
        Ended { exit_code: Option<i64>, problem: Option<String> },
    }
    match message {
        Ok(Some(Ok(Message::Binary(piece)))) => Said::Printed(piece),
        Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str(&text) {
            Ok(Word::Started {}) => Said::Started,
            Ok(Word::Refused(problem)) => {
                let status = problem.get("status").and_then(Value::as_u64).and_then(|s| u16::try_from(s).ok());
                Said::End(End::Refused(Error::from_response(status.unwrap_or(500), Some(problem), None)))
            }
            Ok(Word::Ended { exit_code, problem }) => Said::End(End::Ended { exit_code, problem }),
            Err(_) => Said::Nothing,
        },
        Ok(Some(Ok(Message::Close(frame)))) => Said::End(End::Lost(match frame {
            Some(frame) if !frame.reason.is_empty() => frame.reason.to_string(),
            Some(frame) => format!("closed with {}", u16::from(frame.code)),
            None => "closed".to_owned(),
        })),
        Ok(Some(Ok(_))) => Said::Nothing,
        Ok(Some(Err(err))) => Said::End(End::Lost(err.to_string())),
        Ok(None) => Said::End(End::Lost("closed".to_owned())),
        Err(_) => Said::End(End::Lost("the API says nothing any more".to_owned())),
    }
}

#[cfg(test)]
mod tests {
    use std::io::{self, Write};
    use std::sync::{Arc, Mutex};

    use super::*;
    use crate::socket::testing::sockets;

    const SOON: Duration = Duration::from_secs(20);

    /// A pipe that takes nothing until the other end of `open` is gone.
    struct Stuck {
        open: std::sync::mpsc::Receiver<()>,
        text: Arc<Mutex<Vec<u8>>>,
    }

    impl Write for Stuck {
        fn write(&mut self, text: &[u8]) -> io::Result<usize> {
            let _ = self.open.recv();
            self.text.lock().unwrap().extend_from_slice(text);
            Ok(text.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    /// A pipe whose reader has gone.
    struct Gone;

    impl Write for Gone {
        fn write(&mut self, _: &[u8]) -> io::Result<usize> {
            Err(ErrorKind::BrokenPipe.into())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn printed(channel: u8, text: &[u8]) -> Message {
        Message::binary([&[channel][..], text].concat())
    }

    async fn heard(api: &mut Ws) -> Message {
        timeout(SOON, api.next()).await.unwrap().unwrap().unwrap()
    }

    #[tokio::test]
    async fn output_that_stands_still_pauses_the_command_and_nothing_of_it_is_lost() {
        let (ws, mut api) = sockets().await;
        let (mut to_api, mut from_api) = ws.split();
        let (open, stuck) = std::sync::mpsc::channel();
        let text = Arc::default();
        let mut printer = Printer::new(Stuck { open: stuck, text: Arc::clone(&text) }, io::sink());
        let (pause, pauses) = mpsc::unbounded_channel();
        let (typed, keys) = mpsc::channel(1);
        let limits = Limits { silence: SOON, standstill: Duration::from_millis(500), enough: 8, most: 1 << 20 };
        let there = async move {
            api.send(printed(1, b"the first piece")).await.unwrap();
            assert_eq!(heard(&mut api).await, Message::text(r#"{"pause":true}"#));
            typed.send(vec![STDIN, b'q']).await.unwrap();
            // What was on its way already.
            for _ in 0..100 {
                api.send(printed(1, &[b'.'; 1000])).await.unwrap();
            }
            drop(open);
            assert_eq!(heard(&mut api).await, Message::text(r#"{"pause":false}"#));
            assert_eq!(heard(&mut api).await, printed(STDIN, b"q"), "waits as long as the command stands still");
            drop(typed);
            assert_eq!(heard(&mut api).await, Message::text(r#"{"eof":true}"#));
            api.send(printed(1, b"the last piece")).await.unwrap();
            api.send(Message::text(r#"{"ended":{"exit_code":7,"problem":null}}"#)).await.unwrap();
            api
        };
        let here = async {
            tokio::select! {
                end = down(&mut from_api, &mut printer, &pause, limits) => end,
                never = up(&mut to_api, pauses, keys, Window::new(false).unwrap()) => match never {},
            }
        };
        let (end, _api) = timeout(SOON, async { tokio::join!(here, there) }).await.unwrap();
        assert!(matches!(end, End::Ended { exit_code: Some(7), problem: None }), "{end:?}");
        timeout(SOON, printer.rest()).await.unwrap();
        let text = text.lock().unwrap();
        assert_eq!(text.len(), 15 + 100 * 1000 + 14);
        assert!(text.starts_with(b"the first piece...") && text.ends_with(b"...the last piece"));
    }

    /// How `down` ends after `messages`, when stdout is `out` and the API then says nothing for `silence`.
    async fn end_of(messages: Vec<Message>, out: impl Write + Send + 'static, silence: Duration) -> End {
        let (mut ws, mut api) = sockets().await;
        for message in messages {
            api.send(message).await.unwrap();
        }
        let limits = Limits { silence, ..LIMITS };
        let mut printer = Printer::new(out, io::sink());
        timeout(SOON, down(&mut ws, &mut printer, &mpsc::unbounded_channel().0, limits)).await.unwrap()
    }

    #[tokio::test]
    async fn a_connection_that_says_nothing_is_lost() {
        let silence = Duration::from_millis(100);
        assert!(matches!(end_of(vec![], io::sink(), silence).await, End::Lost(_)));
        // Whatever comes is a sign that it is still there, but it has to go on.
        let ping = Message::Ping(Bytes::new());
        assert!(matches!(end_of(vec![printed(1, b"a"), ping], io::sink(), silence).await, End::Lost(_)));
    }

    #[tokio::test]
    async fn output_that_nobody_reads_is_the_end() {
        let end = end_of(vec![printed(1, b"a line")], Gone, SOON).await;
        assert!(matches!(end, End::Unwritten(ErrorKind::BrokenPipe)), "{end:?}");
    }

    #[test]
    fn words_of_the_api() {
        let said = |text: &'static str| said(Ok(Some(Ok(Message::text(text)))));
        assert!(matches!(said(r#"{"started":{"instance_id":"i","new":1}}"#), Said::Started));
        assert!(matches!(said(r#"{"of a newer server":{}}"#), Said::Nothing));
        let ended = said(r#"{"ended":{"exit_code":null,"problem":"idle"}}"#);
        assert!(matches!(ended, Said::End(End::Ended { exit_code: None, problem: Some(_) })), "{ended:?}");
        let refused = said(r#"{"refused":{"status":409,"code":"too_many_commands","detail":"8 run already."}}"#);
        let Said::End(End::Refused(err)) = refused else { panic!("{refused:?}") };
        assert_eq!(err.to_string(), "8 run already. (409 too_many_commands)");
    }
}
