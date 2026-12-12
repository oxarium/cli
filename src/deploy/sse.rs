//! Server-Sent Events, as far as the live log tail needs them
//! (`GET /v1/environments/{id}/logs/stream`: `line` and `ping`).

use std::io::{BufRead, BufReader, Read};

/// The longest line read; a `LogLine` is at most 16 KiB of text plus its fields.
const MAX_LINE_BYTES: usize = 256 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Event {
    /// `message` when the stream names none.
    pub event: String,
    pub data: String,
}

/// Reads events from a stream until it ends.
pub struct Events<R> {
    reader: BufReader<R>,
}

impl<R: Read> Events<R> {
    pub fn new(reader: R) -> Self {
        Self { reader: BufReader::new(reader) }
    }
}

impl<R: Read> Iterator for Events<R> {
    type Item = std::io::Result<Event>;

    /// The next event with data. `None` at the end of the stream; an event cut
    /// off by the end is dropped, as the standard says.
    fn next(&mut self) -> Option<Self::Item> {
        let mut event = String::new();
        let mut data: Option<String> = None;
        let mut buffer = Vec::new();
        loop {
            buffer.clear();
            let limited = (&mut self.reader).take(MAX_LINE_BYTES as u64 + 1);
            match { limited }.read_until(b'\n', &mut buffer) {
                Ok(0) => return None,
                Ok(_) => {}
                Err(err) => return Some(Err(err)),
            }
            if buffer.len() > MAX_LINE_BYTES {
                return Some(Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "an event line is too long")));
            }
            if buffer.last() != Some(&b'\n') {
                return None;
            }
            buffer.pop();
            if buffer.last() == Some(&b'\r') {
                buffer.pop();
            }
            let line = String::from_utf8_lossy(&buffer);
            if line.is_empty() {
                // A blank line ends the event; one without data is not dispatched.
                if let Some(data) = data.take() {
                    let event = if event.is_empty() { "message".to_owned() } else { std::mem::take(&mut event) };
                    return Some(Ok(Event { event, data }));
                }
                event.clear();
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = match line.split_once(':') {
                Some((field, value)) => (field, value.strip_prefix(' ').unwrap_or(value)),
                None => (line.as_ref(), ""),
            };
            match field {
                "event" => value.clone_into(&mut event),
                "data" => match &mut data {
                    Some(existing) => {
                        existing.push('\n');
                        existing.push_str(value);
                    }
                    None => data = Some(value.to_owned()),
                },
                _ => {}
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn events(text: &str) -> Vec<Event> {
        Events::new(text.as_bytes()).map(|e| e.unwrap()).collect()
    }

    fn event(name: &str, data: &str) -> Event {
        Event { event: name.to_owned(), data: data.to_owned() }
    }

    #[test]
    fn lines_and_pings() {
        let stream = "event: line\ndata: {\"ts\":\"t\",\"stream\":\"stdout\",\"line\":\"a: b\"}\n\n\
                      event: ping\ndata: {}\n\n\
                      : a comment keeps the connection open\n\n\
                      event:line\ndata:{\"line\":\"no space\"}\r\n\r\n";
        assert_eq!(
            events(stream),
            [
                event("line", "{\"ts\":\"t\",\"stream\":\"stdout\",\"line\":\"a: b\"}"),
                event("ping", "{}"),
                event("line", "{\"line\":\"no space\"}"),
            ]
        );
    }

    #[test]
    fn multi_line_data_and_defaults() {
        assert_eq!(events("data: one\ndata: two\n\n"), [event("message", "one\ntwo")]);
        assert_eq!(events("data\n\n"), [event("message", "")]);
        assert_eq!(events("id: 7\nretry: 1000\nevent: line\ndata: x\n\n"), [event("line", "x")]);
        // An event name without data is not an event, and does not leak into the next one.
        assert_eq!(events("event: ping\n\ndata: x\n\n"), [event("message", "x")]);
    }

    #[test]
    fn a_cut_off_event_is_dropped() {
        assert_eq!(events("event: line\ndata: whole\n\nevent: line\ndata: cut"), [event("line", "whole")]);
        assert_eq!(events("event: line\ndata: no blank line\n"), []);
        assert_eq!(events(""), []);
    }

    #[test]
    fn invalid_utf8_and_long_lines() {
        let mut bytes = b"data: caf".to_vec();
        bytes.extend([0xff, b'\n', b'\n']);
        let got: Vec<Event> = Events::new(&bytes[..]).map(|e| e.unwrap()).collect();
        assert_eq!(got, [event("message", "caf\u{fffd}")]);

        let long = format!("data: {}\n\n", "x".repeat(MAX_LINE_BYTES + 10));
        let mut events = Events::new(long.as_bytes());
        assert!(events.next().unwrap().is_err());
    }

    #[test]
    fn read_errors_are_reported() {
        struct Broken(bool);
        impl Read for Broken {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                if self.0 {
                    return Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "idle"));
                }
                self.0 = true;
                let text = b"event: line\ndata: first\n\n";
                buf[..text.len()].copy_from_slice(text);
                Ok(text.len())
            }
        }
        let mut events = Events::new(Broken(false));
        assert_eq!(events.next().unwrap().unwrap(), event("line", "first"));
        assert_eq!(events.next().unwrap().unwrap_err().kind(), std::io::ErrorKind::TimedOut);
    }
}
