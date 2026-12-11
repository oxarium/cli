//! A small `.env` parser for `vars import`.
//!
//! Supported: `KEY=value`, optional `export ` prefix, blank lines, `#` comment
//! lines, inline comments after unquoted values (` # ...`), single quotes
//! (literal, may span lines) and double quotes (`\n \r \t \" \\` escapes, may
//! span lines). No variable expansion: `${X}` stays as written. Error messages
//! name the line and key, never the value.

use crate::error::{Error, Result};

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub key: String,
    pub value: String,
    pub line: usize,
}

struct Cursor<'a> {
    s: &'a str,
    pos: usize,
    line: usize,
}

impl<'a> Cursor<'a> {
    fn rest(&self) -> &'a str {
        self.s.get(self.pos..).unwrap_or("")
    }

    fn peek(&self) -> Option<char> {
        self.rest().chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        if c == '\n' {
            self.line += 1;
        }
        Some(c)
    }

    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\r')) {
            self.bump();
        }
    }

    fn at_eol(&self) -> bool {
        matches!(self.peek(), None | Some('\n'))
    }

    /// Text up to (not including) the end of the line; the newline is consumed.
    fn take_line(&mut self) -> &'a str {
        let rest = self.rest();
        let end = rest.find('\n').unwrap_or(rest.len());
        let text = &rest[..end];
        self.pos += end;
        self.bump();
        text
    }
}

fn error(line: usize, key: Option<&str>, what: &str) -> Error {
    match key {
        Some(key) => Error::invalid(format!(".env line {line} ({key}): {what}")),
        None => Error::invalid(format!(".env line {line}: {what}")),
    }
}

pub fn parse(input: &str) -> Result<Vec<Entry>> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut c = Cursor { s: input, pos: 0, line: 1 };
    let mut entries = Vec::new();
    loop {
        while matches!(c.peek(), Some(' ' | '\t' | '\r' | '\n')) {
            c.bump();
        }
        if c.peek().is_none() {
            break;
        }
        let line = c.line;
        if c.peek() == Some('#') {
            c.take_line();
            continue;
        }
        if c.rest().starts_with("export ") || c.rest().starts_with("export\t") {
            c.pos += "export".len();
            c.skip_inline_ws();
        }
        let key_end = c.rest().find(['=', '\n']).unwrap_or(c.rest().len());
        let key = c.rest()[..key_end].trim().to_owned();
        c.pos += key_end;
        if c.peek() != Some('=') {
            return Err(error(line, None, "expected KEY=VALUE"));
        }
        if key.is_empty() || key.contains(char::is_whitespace) {
            return Err(error(line, None, "invalid key"));
        }
        c.bump();
        c.skip_inline_ws();
        let value = match c.peek() {
            Some(quote @ ('"' | '\'')) => {
                c.bump();
                let value = if quote == '"' { double_quoted(&mut c) } else { single_quoted(&mut c) }
                    .ok_or_else(|| error(line, Some(&key), "missing closing quote"))?;
                c.skip_inline_ws();
                if c.peek() == Some('#') {
                    c.take_line();
                } else if c.at_eol() {
                    c.bump();
                } else {
                    return Err(error(line, Some(&key), "unexpected text after the closing quote"));
                }
                value
            }
            _ => unquoted(c.take_line()),
        };
        entries.push(Entry { key, value, line });
    }
    Ok(entries)
}

fn unquoted(raw: &str) -> String {
    let cut = raw.char_indices().find(|&(i, ch)| ch == '#' && i > 0 && raw[..i].ends_with([' ', '\t'])).map(|(i, _)| i);
    raw[..cut.unwrap_or(raw.len())].trim_end().to_owned()
}

fn single_quoted(c: &mut Cursor<'_>) -> Option<String> {
    let mut value = String::new();
    loop {
        match c.bump()? {
            '\'' => return Some(value),
            ch => value.push(ch),
        }
    }
}

fn double_quoted(c: &mut Cursor<'_>) -> Option<String> {
    let mut value = String::new();
    loop {
        match c.bump()? {
            '"' => return Some(value),
            '\\' => match c.bump()? {
                'n' => value.push('\n'),
                'r' => value.push('\r'),
                't' => value.push('\t'),
                '"' => value.push('"'),
                '\\' => value.push('\\'),
                other => {
                    value.push('\\');
                    value.push(other);
                }
            },
            ch => value.push(ch),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kv(input: &str) -> Vec<(String, String)> {
        parse(input).unwrap().into_iter().map(|e| (e.key, e.value)).collect()
    }

    fn pair(k: &str, v: &str) -> (String, String) {
        (k.to_owned(), v.to_owned())
    }

    #[test]
    fn basic_forms() {
        let input = "# comment\n\nA=1\nexport B = two words  \nC=\nD=x # note\nE=a#b\r\nF=${A}\n";
        assert_eq!(
            kv(input),
            vec![
                pair("A", "1"),
                pair("B", "two words"),
                pair("C", ""),
                pair("D", "x"),
                pair("E", "a#b"),
                pair("F", "${A}")
            ]
        );
    }

    #[test]
    fn quoted_values() {
        let input =
            "A=\"line1\\nline2 \\\"q\\\" \\\\ \\x\"\nB='lit \\n $X # not a comment'\nC=\"multi\nline\" # c\nD='' \n";
        assert_eq!(
            kv(input),
            vec![
                pair("A", "line1\nline2 \"q\" \\ \\x"),
                pair("B", "lit \\n $X # not a comment"),
                pair("C", "multi\nline"),
                pair("D", ""),
            ]
        );
    }

    #[test]
    fn line_numbers_follow_multiline_values() {
        let entries = parse("A=\"1\n2\n3\"\nB=4\n").unwrap();
        assert_eq!(entries[1].line, 4);
    }

    #[test]
    fn errors_do_not_contain_values() {
        for input in ["NOEQUALS\n", "A B=1\n", "=1\n", "K=\"secret-unterminated\n", "K='secret' trailing\n"] {
            let err = parse(input).unwrap_err().to_string();
            assert!(!err.contains("secret"), "{err}");
            assert!(err.contains("line 1"), "{err}");
        }
    }

    #[test]
    fn bom_and_crlf() {
        assert_eq!(kv("\u{feff}A=1\r\nB=\"2\"\r\n"), vec![pair("A", "1"), pair("B", "2")]);
    }
}
