//! Output: JSON with `--json`, else text, with ANSI styles only on a
//! terminal (and never with `NO_COLOR` or `TERM=dumb`).

use std::fmt::Display;
use std::io::{IsTerminal, Write};

use serde::Serialize;

pub struct Out {
    pub json: bool,
    pub ansi: Ansi,
}

impl Out {
    pub fn new(json: bool) -> Out {
        Out {
            json,
            ansi: Ansi {
                on: !json && Ansi::allowed(std::io::stdout().is_terminal()),
            },
        }
    }

    /// Prints `value` as JSON with `--json`, else the text that `text`
    /// builds.
    pub fn emit<T: Serialize + ?Sized>(&self, value: &T, text: impl FnOnce(Ansi) -> String) {
        if self.json {
            print_json(value);
        } else {
            let t = text(self.ansi);
            if !t.is_empty() {
                stdout_line(t.trim_end());
            }
        }
    }

    /// The rows of a list to print: `--limit`, else all with `--json`
    /// (a program reads them all) and a page of [`TEXT_PAGE`] in text.
    pub fn limit(&self, limit: Option<u32>) -> u32 {
        limit.unwrap_or(if self.json { 0 } else { TEXT_PAGE })
    }
}

/// The rows of a list that text shows by default.
const TEXT_PAGE: u32 = 100;

pub fn print_json<T: Serialize + ?Sized>(value: &T) {
    // Straight into one buffer: no copy of the whole text, and one write
    // per buffer, not one per line (stdout flushes at each line break).
    let mut out = std::io::BufWriter::with_capacity(1 << 16, std::io::stdout().lock());
    let r = serde_json::to_writer_pretty(&mut out, value)
        .map_err(|e| match e.io_error_kind() {
            Some(kind) => std::io::Error::from(kind),
            // Only maps with non-string keys fail; no output type has one.
            None => panic!("output does not serialize as JSON: {e}"),
        })
        .and_then(|()| writeln!(out))
        .and_then(|()| out.flush());
    if let Err(e) = r {
        write_failed(e);
    }
}

/// Writes one line to stdout. A closed pipe (`inza note list | head`) ends
/// the program quietly instead of panicking.
pub fn stdout_line(s: impl Display) {
    let mut out = std::io::BufWriter::with_capacity(1 << 16, std::io::stdout().lock());
    if let Err(e) = writeln!(out, "{s}").and_then(|()| out.flush()) {
        write_failed(e);
    }
}

fn write_failed(e: std::io::Error) -> ! {
    if e.kind() == std::io::ErrorKind::BrokenPipe {
        std::process::exit(0);
    }
    stderr_line(format_args!("error: cannot write the output: {e}"));
    std::process::exit(1);
}

/// Writes a prompt, without a line break, to stdout. A closed terminal is
/// not an error here: the read that follows ends the input.
pub fn prompt(s: &str) {
    let mut out = std::io::stdout().lock();
    let _ = out.write_all(s.as_bytes()).and_then(|()| out.flush());
}

/// Writes one line to stderr: progress and errors. A closed stderr (a
/// closed terminal, `2>&1 | head`) loses the line but never stops the
/// command, as `eprintln!` does with a panic.
pub fn stderr_line(s: impl Display) {
    let _ = writeln!(std::io::stderr().lock(), "{s}");
}

/// ANSI text styles; plain text when off.
#[derive(Clone, Copy, Debug, Default)]
pub struct Ansi {
    pub on: bool,
}

impl Ansi {
    /// Styles are on for a terminal, unless `NO_COLOR` is set or the
    /// terminal is `dumb`.
    pub fn allowed(is_terminal: bool) -> bool {
        is_terminal
            && std::env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
            && std::env::var("TERM").map_or(true, |t| t != "dumb")
    }

    pub fn stderr() -> Ansi {
        Ansi {
            on: Ansi::allowed(std::io::stderr().is_terminal()),
        }
    }

    /// `s` wrapped in the SGR `codes` (such as `1` or `1;4`).
    pub fn sgr(self, codes: &str, s: &str) -> String {
        if self.on && !codes.is_empty() && !s.is_empty() {
            format!("\x1b[{codes}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }

    pub fn bold(self, s: &str) -> String {
        self.sgr("1", s)
    }

    pub fn dim(self, s: &str) -> String {
        self.sgr("2", s)
    }

    pub fn red(self, s: &str) -> String {
        self.sgr("31", s)
    }

    pub fn green(self, s: &str) -> String {
        self.sgr("32", s)
    }

    pub fn yellow(self, s: &str) -> String {
        self.sgr("33", s)
    }
}
