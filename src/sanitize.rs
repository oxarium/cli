//! Terminal-safe rendering of strings that come from the API.
//!
//! Project names, actor names, audit metadata and approval notes are written
//! by other people. Printed raw, they could carry ANSI escape sequences (move
//! the cursor, rewrite earlier lines, set the window title) or bidirectional
//! overrides that make text read differently from what it is. Human output
//! passes every server-provided string through [`display`]. JSON output does
//! not need this: `serde_json` escapes control characters.

/// Replaces control characters and bidi controls with visible escapes.
pub fn display(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        if is_unsafe(c) {
            match c {
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                _ => out.push_str(&format!("\\u{{{:x}}}", c as u32)),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn is_unsafe(c: char) -> bool {
    c.is_control() // C0, DEL and C1 (includes ESC and CSI)
        || matches!(c,
            '\u{061c}'                 // arabic letter mark
            | '\u{200e}' | '\u{200f}'  // LRM, RLM
            | '\u{202a}'..='\u{202e}'  // LRE, RLE, PDF, LRO, RLO
            | '\u{2066}'..='\u{2069}'  // LRI, RLI, FSI, PDI
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plain_text_is_unchanged() {
        assert_eq!(display("my-app Ünïcode 日本"), "my-app Ünïcode 日本");
    }

    #[test]
    fn escapes_terminal_controls() {
        assert_eq!(display("a\u{1b}[2Jb"), "a\\u{1b}[2Jb");
        assert_eq!(display("x\u{9b}31m"), "x\\u{9b}31m");
        assert_eq!(display("l1\nl2\r\t"), "l1\\nl2\\r\\t");
        assert_eq!(display("\u{7f}"), "\\u{7f}");
    }

    #[test]
    fn escapes_bidi_overrides() {
        assert_eq!(display("abc\u{202e}fed"), "abc\\u{202e}fed");
        assert_eq!(display("\u{2066}x\u{2069}"), "\\u{2066}x\\u{2069}");
    }
}
