//! Terminal interaction: hidden input, confirmations, stdin.

use std::io::{BufRead, IsTerminal, Read, Write};

use crate::error::{Error, Result};

pub fn stdin_is_tty() -> bool {
    std::io::stdin().is_terminal()
}

/// Both stdin and stderr are terminals: a human can answer a question.
pub fn interactive() -> bool {
    stdin_is_tty() && std::io::stderr().is_terminal()
}

/// Reads a secret without echo from the terminal.
pub fn secret(prompt: &str) -> Result<String> {
    rpassword::prompt_password(prompt).map_err(|e| Error::io("cannot read from the terminal", &e))
}

/// Reads one line from the terminal (echoed).
pub fn line(prompt: &str) -> Result<String> {
    Ok(answer(prompt)?.unwrap_or_default())
}

/// The same, `None` when nobody answers (Ctrl-D): not what Enter alone says, where that means something.
pub fn answer(prompt: &str) -> Result<Option<String>> {
    let mut err = std::io::stderr().lock();
    let _ = write!(err, "{prompt}");
    let _ = err.flush();
    let mut answer = String::new();
    let read = std::io::stdin().lock().read_line(&mut answer);
    let read = read.map_err(|e| Error::io("cannot read from the terminal", &e))?;
    Ok((read > 0).then(|| answer.trim().to_owned()))
}

/// Asks a yes/no question; anything but `y`/`yes` is no.
pub fn confirm(prompt: &str) -> Result<bool> {
    let answer = line(&format!("{prompt} [y/N] "))?;
    Ok(matches!(answer.to_ascii_lowercase().as_str(), "y" | "yes"))
}

/// Reads all of stdin as UTF-8, up to `limit` bytes.
pub fn read_stdin(limit: usize) -> Result<String> {
    read_limited(std::io::stdin().lock(), limit, "stdin")
}

/// Reads a reader fully as UTF-8, failing beyond `limit` bytes.
pub fn read_limited(reader: impl Read, limit: usize, what: &str) -> Result<String> {
    let mut bytes = Vec::new();
    let cap = u64::try_from(limit).unwrap_or(u64::MAX).saturating_add(1);
    reader.take(cap).read_to_end(&mut bytes).map_err(|e| Error::io(&format!("cannot read {what}"), &e))?;
    if bytes.len() > limit {
        return Err(Error::invalid(format!("{what} is larger than {limit} bytes")));
    }
    String::from_utf8(bytes).map_err(|_| Error::invalid(format!("{what} is not valid UTF-8")))
}

/// Removes one trailing line break (`echo value | ...` adds one).
pub fn strip_one_newline(mut s: String) -> String {
    if s.ends_with('\n') {
        s.pop();
        if s.ends_with('\r') {
            s.pop();
        }
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn newline_stripping() {
        assert_eq!(strip_one_newline("v\n".into()), "v");
        assert_eq!(strip_one_newline("v\r\n".into()), "v");
        assert_eq!(strip_one_newline("v\n\n".into()), "v\n");
        assert_eq!(strip_one_newline("v".into()), "v");
    }

    #[test]
    fn limited_reads() {
        assert_eq!(read_limited(&b"abc"[..], 3, "x").unwrap(), "abc");
        assert!(read_limited(&b"abcd"[..], 3, "x").is_err());
        assert!(read_limited(&[0xff, 0xfe][..], 10, "x").is_err());
    }
}
