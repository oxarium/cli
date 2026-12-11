//! Output: the API's JSON with `--json`, otherwise concise human text.
//!
//! - Results go to stdout; notes, warnings and errors to stderr.
//! - `--json` prints exactly what the API returned (pretty on a terminal,
//!   compact otherwise); errors are the problem+json object on stderr.
//! - Colors only on a terminal, never with `NO_COLOR` or `TERM=dumb`. No spinners.
//! - Every server-provided string in human output goes through
//!   [`sanitize::display`] (see `sanitize.rs`).
//! - Writes ignore errors such as a closed pipe (`paas ... | head`).

use std::io::{IsTerminal, Write};

use serde_json::Value;
use unicode_width::UnicodeWidthStr;

use crate::api::Json;
use crate::api::models::Approval;
use crate::error::{self, Error};
use crate::sanitize::display;

#[derive(Clone, Copy, Debug)]
pub struct Output {
    json: bool,
    stdout_tty: bool,
    color_out: bool,
    color_err: bool,
}

#[derive(Clone, Copy)]
enum Style {
    Bold,
    Dim,
    Green,
    Yellow,
    Red,
}

impl Style {
    fn code(self) -> &'static str {
        match self {
            Self::Bold => "1",
            Self::Dim => "2",
            Self::Green => "32",
            Self::Yellow => "33",
            Self::Red => "31",
        }
    }
}

fn paint(enabled: bool, style: Style, text: &str) -> String {
    if enabled { format!("\x1b[{}m{text}\x1b[0m", style.code()) } else { text.to_owned() }
}

/// Colors are allowed by the environment (`NO_COLOR`, `TERM=dumb`).
fn color_allowed() -> bool {
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
    let dumb = std::env::var("TERM").is_ok_and(|t| t == "dumb");
    !no_color && !dumb
}

fn write_out(text: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(text.as_bytes());
    let _ = out.flush();
}

fn write_err(text: &str) {
    let mut err = std::io::stderr().lock();
    let _ = err.write_all(text.as_bytes());
    let _ = err.flush();
}

impl Output {
    pub fn new(json: bool) -> Self {
        let allowed = color_allowed();
        let stdout_tty = std::io::stdout().is_terminal();
        Self {
            json,
            stdout_tty,
            color_out: allowed && stdout_tty,
            color_err: allowed && std::io::stderr().is_terminal(),
        }
    }

    pub fn is_json(&self) -> bool {
        self.json
    }

    /// Prints a JSON value on stdout (pretty on a terminal, one line otherwise).
    pub fn json_value(&self, value: &Value) {
        let text = if self.stdout_tty { serde_json::to_string_pretty(value) } else { serde_json::to_string(value) };
        if let Ok(text) = text {
            write_out(&format!("{text}\n"));
        }
    }

    pub fn line(&self, text: &str) {
        write_out(&format!("{text}\n"));
    }

    pub fn success(&self, text: &str) {
        self.line(&format!("{} {text}", paint(self.color_out, Style::Green, "ok")));
    }

    pub fn note(&self, text: &str) {
        write_err(&format!("{}\n", paint(self.color_err, Style::Dim, text)));
    }

    pub fn warn(&self, text: &str) {
        write_err(&format!("{} {text}\n", paint(self.color_err, Style::Yellow, "warning:")));
    }

    pub fn error(&self, err: &Error) {
        if self.json {
            let problem = error::with_hint(err.to_problem_json(), err.hint());
            if let Ok(text) = serde_json::to_string(&problem) {
                write_err(&format!("{text}\n"));
            }
            return;
        }
        // Server-provided detail is untrusted text.
        write_err(&format!("{} {}\n", paint(self.color_err, Style::Red, "error:"), display(&err.to_string())));
        if let Some(hint) = err.hint() {
            write_err(&format!("{}\n", paint(self.color_err, Style::Dim, &format!("hint: {hint}"))));
        }
    }

    pub fn table(&self, headers: &[&str], rows: &[Vec<String>]) {
        self.line(&render_table(headers, rows, self.color_out));
    }

    /// `key  value` lines for a single resource.
    pub fn fields(&self, pairs: &[(&str, String)]) {
        let width = pairs.iter().map(|(k, _)| k.width()).max().unwrap_or(0);
        let mut text = String::new();
        for (key, value) in pairs {
            let label = format!("{key:<width$}");
            text.push_str(&format!("{}  {}\n", paint(self.color_out, Style::Bold, &label), display(value)));
        }
        write_out(&text);
    }

    /// The `202` outcome: printed as JSON with `--json`, otherwise explained.
    pub fn held(&self, approval: &Json<Approval>) {
        if self.json {
            self.json_value(&approval.raw);
            return;
        }
        let a = &approval.value;
        let what = match a.action.as_str() {
            "variable.set" => "set",
            "variable.delete" => "delete",
            other => other,
        };
        self.line(&format!(
            "{} {what} {} in {}/{} is waiting for approval",
            paint(self.color_out, Style::Yellow, "held"),
            display(&a.resource.key),
            display(&a.resource.project_name),
            display(&a.resource.environment_name),
        ));
        self.line(&format!("approval id  {}", display(&a.id)));
        self.line(&format!("expires      {}", short_time(&a.expires_at)));
        self.note("Nothing was changed yet. A workspace owner or admin must approve it in the dashboard.");
    }
}

/// Renders an aligned table; every cell is sanitized.
pub fn render_table(headers: &[&str], rows: &[Vec<String>], color: bool) -> String {
    let rows: Vec<Vec<String>> = rows.iter().map(|r| r.iter().map(|c| display(c)).collect()).collect();
    let mut widths: Vec<usize> = headers.iter().map(|h| h.width()).collect();
    for row in &rows {
        for (i, cell) in row.iter().enumerate() {
            if let Some(w) = widths.get_mut(i) {
                *w = (*w).max(cell.width());
            }
        }
    }
    let render_row = |cells: &[String]| -> String {
        let last = cells.len().saturating_sub(1);
        let mut line = String::new();
        for (i, cell) in cells.iter().enumerate() {
            line.push_str(cell);
            if i < last {
                let pad = widths.get(i).copied().unwrap_or(0).saturating_sub(cell.width()) + 2;
                line.push_str(&" ".repeat(pad));
            }
        }
        line
    };
    let header_cells: Vec<String> = headers.iter().map(|h| h.to_uppercase()).collect();
    let mut out = paint(color, Style::Bold, &render_row(&header_cells));
    for row in &rows {
        out.push('\n');
        out.push_str(&render_row(row));
    }
    out
}

/// `2026-12-11T09:28:59.123Z` -> `2026-12-11 09:28:59` (UTC).
pub fn short_time(ts: &str) -> String {
    match (ts.get(..10), ts.get(10..11), ts.get(11..19)) {
        (Some(date), Some("T"), Some(time)) => format!("{date} {time}"),
        _ => display(ts),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_alignment_and_sanitizing() {
        let rows = vec![
            vec!["shop".to_owned(), "0193".to_owned(), "x".to_owned()],
            vec!["日本\u{1b}[31m".to_owned(), "1".to_owned(), "y".to_owned()],
        ];
        let text = render_table(&["name", "id", "z"], &rows, false);
        let lines: Vec<&str> = text.lines().collect();
        // Column 0 is 14 cells wide: "日本" is 4 cells plus the 10-character escape.
        let sp = |n| " ".repeat(n);
        assert_eq!(lines[0], format!("NAME{}ID{}Z", sp(12), sp(4)));
        assert_eq!(lines[1], format!("shop{}0193{}x", sp(12), sp(2)));
        assert_eq!(lines[2], format!("日本\\u{{1b}}[31m{}1{}y", sp(2), sp(5)));
        assert!(!text.contains('\u{1b}'));
    }

    #[test]
    fn color_only_when_enabled() {
        assert_eq!(render_table(&["a"], &[], false), "A");
        assert_eq!(render_table(&["a"], &[], true), "\u{1b}[1mA\u{1b}[0m");
    }

    #[test]
    fn time_formatting() {
        assert_eq!(short_time("2026-12-11T09:28:59.123456Z"), "2026-12-11 09:28:59");
        assert_eq!(short_time("2026-12-11T09:28:59Z"), "2026-12-11 09:28:59");
        assert_eq!(short_time("soon"), "soon");
        assert_eq!(short_time(""), "");
    }
}
