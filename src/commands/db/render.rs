//! Rendering of SQL console results and errors. Pure functions.
//!
//! - `table` is for humans: every value goes through [`display`] (control and
//!   bidi characters escaped), long values are shortened, `NULL` is marked.
//! - `csv` (RFC 4180, header row) and `tsv` (PostgreSQL text escapes) are
//!   exact, except that on a terminal control characters are escaped as in
//!   `table`. CSV guards against spreadsheet formulas unless told not to.
//! - JSON output is the response body as received (see `query.rs`).

use serde_json::Value;
use unicode_width::{UnicodeWidthChar, UnicodeWidthStr};

use crate::api::models::QueryResult;
use crate::output::dim;
use crate::sanitize::display;

/// Longest cell in `table` output, in terminal columns.
const MAX_CELL_WIDTH: usize = 80;

/// The text of a value; `None` for SQL NULL. Strings are as stored; numbers
/// and booleans as JSON writes them.
pub fn value_text(value: &Value) -> Option<String> {
    match value {
        Value::Null => None,
        Value::String(s) => Some(s.clone()),
        other => Some(other.to_string()),
    }
}

/// Shortens `s` to at most `max` terminal columns, ending with `…`.
fn shorten(s: &str, max: usize) -> (String, bool) {
    if s.width() <= max {
        return (s.to_owned(), false);
    }
    let mut out = String::new();
    let mut width = 0;
    for c in s.chars() {
        let w = c.width().unwrap_or(0);
        if width + w > max.saturating_sub(1) {
            break;
        }
        out.push(c);
        width += w;
    }
    out.push('…');
    (out, true)
}

/// An aligned table with a header, a rule and one line per row. Returns the
/// text and whether a value was shortened.
pub fn table(result: &QueryResult, color: bool) -> (String, bool) {
    let mut shortened = false;
    let mut cell = |value: &Value| -> (String, usize, bool) {
        match value_text(value) {
            None => (dim(color, "NULL"), 4, false),
            Some(text) => {
                let (text, cut) = shorten(&display(&text), MAX_CELL_WIDTH);
                shortened |= cut;
                let width = text.width();
                (text, width, value.is_number())
            }
        }
    };
    let rows: Vec<Vec<(String, usize, bool)>> = result.rows.iter().map(|r| r.iter().map(&mut cell).collect()).collect();
    let headers: Vec<String> = result.columns.iter().map(|c| shorten(&display(&c.name), MAX_CELL_WIDTH).0).collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.width()).collect();
    for row in &rows {
        for (i, (_, w, _)) in row.iter().enumerate() {
            if let Some(max) = widths.get_mut(i) {
                *max = (*max).max(*w);
            }
        }
    }
    let line = |cells: Vec<(String, usize, bool)>| -> String {
        let last = cells.len().saturating_sub(1);
        let mut out = String::new();
        for (i, (text, w, right)) in cells.into_iter().enumerate() {
            let pad = widths.get(i).copied().unwrap_or(0).saturating_sub(w);
            if right {
                out.push_str(&" ".repeat(pad));
                out.push_str(&text);
            } else {
                out.push_str(&text);
                if i < last {
                    out.push_str(&" ".repeat(pad));
                }
            }
            if i < last {
                out.push_str("  ");
            }
        }
        out
    };
    let header_cells = headers.iter().map(|h| (crate::output::bold(color, h), h.width(), false)).collect();
    let mut out = line(header_cells);
    out.push('\n');
    out.push_str(&widths.iter().map(|w| "-".repeat((*w).max(1))).collect::<Vec<_>>().join("  "));
    for row in rows {
        out.push('\n');
        out.push_str(&line(row));
    }
    out.push('\n');
    (out, shortened)
}

/// A plain decimal number (`-42`, `+1.5`, `.5`, `1e9`): never a formula.
fn is_plain_number(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'+' | b'-')));
    let int = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
    i += int;
    let mut frac = 0;
    if b.get(i) == Some(&b'.') {
        i += 1;
        frac = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        i += frac;
    }
    if int + frac == 0 {
        return false;
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        i += usize::from(matches!(b.get(i), Some(b'+' | b'-')));
        let exp = b[i..].iter().take_while(|c| c.is_ascii_digit()).count();
        if exp == 0 {
            return false;
        }
        i += exp;
    }
    i == b.len()
}

/// Spreadsheets run cells that start with these as formulas (OWASP "CSV
/// injection"): `=`, `+`, `-`, `@`, tab, carriage return.
pub fn is_formula_like(s: &str) -> bool {
    matches!(s.chars().next(), Some('=' | '+' | '-' | '@' | '\t' | '\r')) && !is_plain_number(s)
}

fn csv_field(text: &str, guard: bool) -> String {
    let guarded = guard && is_formula_like(text);
    let text = if guarded { format!("'{text}") } else { text.to_owned() };
    if guarded || text.is_empty() || text.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", text.replace('"', "\"\""))
    } else {
        text
    }
}

/// RFC 4180 with a header row and `\n` line ends, like `psql --csv`: NULL is an
/// empty field, an empty string is `""`. With `guard`, text that a spreadsheet
/// would run as a formula gets a leading `'`. On a `terminal`, control
/// characters are escaped first.
pub fn csv(result: &QueryResult, guard: bool, terminal: bool) -> String {
    let prep = |s: &str| if terminal { display(s) } else { s.to_owned() };
    let mut out = String::new();
    let header: Vec<String> = result.columns.iter().map(|c| csv_field(&prep(&c.name), guard)).collect();
    out.push_str(&header.join(","));
    out.push('\n');
    for row in &result.rows {
        let fields: Vec<String> =
            row.iter().map(|v| value_text(v).map(|t| csv_field(&prep(&t), guard)).unwrap_or_default()).collect();
        out.push_str(&fields.join(","));
        out.push('\n');
    }
    out
}

/// PostgreSQL text-format escapes: backslash, tab, newline, carriage return.
fn tsv_field(text: &str, terminal: bool) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            c if terminal => out.push_str(&display(c.encode_utf8(&mut [0; 4]))),
            c => out.push(c),
        }
    }
    out
}

/// Tab-separated with a header row, like `COPY ... TO STDOUT` text format:
/// NULL is `\N`.
pub fn tsv(result: &QueryResult, terminal: bool) -> String {
    let mut out = String::new();
    let header: Vec<String> = result.columns.iter().map(|c| tsv_field(&c.name, terminal)).collect();
    out.push_str(&header.join("\t"));
    out.push('\n');
    for row in &result.rows {
        let fields: Vec<String> =
            row.iter().map(|v| value_text(v).map_or_else(|| "\\N".to_owned(), |t| tsv_field(&t, terminal))).collect();
        out.push_str(&fields.join("\t"));
        out.push('\n');
    }
    out
}

/// The statement's line at a Postgres error position (1-based, in
/// characters) with a caret under it, like psql:
///
/// ```text
/// LINE 2: where nme = 'x'
///               ^
/// ```
///
/// Terminal-safe. Long lines are cut around the position.
pub fn caret(sql: &str, position: usize) -> Option<String> {
    let chars: Vec<char> = sql.chars().collect();
    let index = position.checked_sub(1)?;
    if index > chars.len() {
        return None;
    }
    let line_start = chars[..index].iter().rposition(|c| *c == '\n').map_or(0, |p| p + 1);
    let line_no = 1 + chars[..index].iter().filter(|c| **c == '\n').count();
    let line_end = chars[index..].iter().position(|c| *c == '\n').map_or(chars.len(), |p| index + p);
    let before: String = chars[line_start..index].iter().collect();
    let after: String = chars[index..line_end].iter().collect();
    let after = after.strip_suffix('\r').unwrap_or(&after);

    let mut before = display(&before);
    if before.width() > 60 {
        while before.width() > 50 {
            before.remove(0);
        }
        before.insert_str(0, "...");
    }
    let (after, _) = shorten(&display(after), 40);
    let prefix = format!("LINE {line_no}: ");
    Some(format!("{prefix}{before}{after}\n{}^", " ".repeat(prefix.width() + before.width())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::models::QueryColumn;
    use serde_json::json;

    fn result(columns: &[&str], rows: Value) -> QueryResult {
        QueryResult {
            columns: columns.iter().map(|c| QueryColumn { name: (*c).into(), column_type: "text".into() }).collect(),
            rows: serde_json::from_value(rows).unwrap(),
            row_count: 0,
            truncated: false,
            command_tag: String::new(),
            duration_ms: 0,
        }
    }

    #[test]
    fn table_aligns_escapes_and_marks_null() {
        let r = result(&["id", "name"], json!([[1, "ann"], [20, null], [3, "evil\u{1b}[2J\u{202e}x"]]));
        let (text, shortened) = table(&r, false);
        assert!(!shortened);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines[0], "id  name");
        assert_eq!(lines[1], format!("--  {}", "-".repeat(22)));
        assert_eq!(lines[2], " 1  ann");
        assert_eq!(lines[3], "20  NULL");
        assert_eq!(lines[4], " 3  evil\\u{1b}[2J\\u{202e}x");
        assert!(!text.contains('\u{1b}') && !text.contains('\u{202e}'));
    }

    #[test]
    fn table_shortens_long_values() {
        let r = result(&["v"], json!([["x".repeat(200)]]));
        let (text, shortened) = table(&r, false);
        assert!(shortened);
        assert!(text.lines().nth(2).is_some_and(|l| l.width() == MAX_CELL_WIDTH && l.ends_with('…')));
    }

    #[test]
    fn csv_quotes_and_distinguishes_null() {
        let r = result(&["a", "b,c"], json!([["x", null], ["", "say \"hi\"\nbye"], [1.5, true]]));
        assert_eq!(csv(&r, true, false), "a,\"b,c\"\nx,\n\"\",\"say \"\"hi\"\"\nbye\"\n1.5,true\n");
    }

    #[test]
    fn csv_guards_formulas_unless_raw() {
        let r = result(
            &["=cmd"],
            json!([
                ["=HYPERLINK(\"http://x\")"],
                ["+1+2"],
                ["-2+3"],
                ["@SUM(A1)"],
                ["\tx"],
                ["-42"],
                ["+1.5e3"],
                [-7],
                ["a=b"]
            ]),
        );
        let guarded = csv(&r, true, false);
        assert_eq!(
            guarded,
            "\"'=cmd\"\n\"'=HYPERLINK(\"\"http://x\"\")\"\n\"'+1+2\"\n\"'-2+3\"\n\"'@SUM(A1)\"\n\"'\tx\"\n-42\n+1.5e3\n-7\na=b\n"
        );
        let raw = csv(&r, false, false);
        assert!(raw.starts_with("=cmd\n\"=HYPERLINK(\"\"http://x\"\")\"\n+1+2\n"), "{raw}");
    }

    #[test]
    fn plain_numbers_are_not_formulas() {
        for n in ["-1", "+2", "-0.5", "-.5", "1e10", "-1E-3", "+3."] {
            assert!(!is_formula_like(n), "{n}");
        }
        for f in ["-", "-e1", "-1-1", "=1", "-1e", "+A1", "@x", "-1 "] {
            assert!(is_formula_like(f), "{f}");
        }
        assert!(!is_formula_like(""));
    }

    #[test]
    fn tsv_uses_copy_escapes() {
        let r = result(&["a\tb", "c"], json!([["x\ty\\z\nw", null], ["", 3]]));
        assert_eq!(tsv(&r, false), "a\\tb\tc\nx\\ty\\\\z\\nw\t\\N\n\t3\n");
    }

    #[test]
    fn terminal_output_escapes_controls_in_csv_and_tsv() {
        let r = result(&["v"], json!([["a\u{1b}]0;x\u{7}b"]]));
        assert!(!csv(&r, true, true).contains('\u{1b}'));
        assert!(!tsv(&r, true).contains('\u{1b}'));
        assert!(csv(&r, true, false).contains('\u{1b}'), "exact when not a terminal");
        assert!(tsv(&r, false).contains('\u{1b}'));
    }

    #[test]
    fn caret_points_at_the_position() {
        assert_eq!(caret("select nme from users", 8).unwrap(), "LINE 1: select nme from users\n               ^");
        let sql = "select id\nfrom users\nwhere nme = 'x'";
        assert_eq!(caret(sql, 28).unwrap(), "LINE 3: where nme = 'x'\n              ^");
        // Wide characters and escapes keep the caret aligned (under the y).
        assert_eq!(
            caret("select '日本', x\u{1b}y", 16).unwrap(),
            format!("LINE 1: select '日本', x\\u{{1b}}y\n{}^", " ".repeat(30))
        );
        // At the very end (e.g. unexpected end of input).
        assert_eq!(caret("select", 7).unwrap(), "LINE 1: select\n              ^");
        assert!(caret("select", 0).is_none());
        assert!(caret("select", 9).is_none());
    }

    #[test]
    fn caret_windows_long_lines() {
        let sql = format!("select {} from t where bad", "a, ".repeat(40));
        let position = sql.find("bad").unwrap() + 1;
        let text = caret(&sql, position).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("LINE 1: ...") && lines[0].ends_with("bad"), "{text}");
        assert_eq!(lines[1].find('^'), lines[0].find("bad"));
    }
}
