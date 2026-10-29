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

    /// Prints text, also with `--json`: for commands whose text is the
    /// result (`--json` callers get [`Out::emit`] instead).
    pub fn text(&self, t: impl Display) {
        stdout_line(t);
    }
}

pub fn print_json<T: Serialize + ?Sized>(value: &T) {
    match serde_json::to_string_pretty(value) {
        Ok(s) => stdout_line(s),
        // Only maps with non-string keys fail; no output type has one.
        Err(e) => panic!("output does not serialize as JSON: {e}"),
    }
}

/// Writes one line to stdout. A closed pipe (`inza note list | head`) ends
/// the program quietly instead of panicking.
pub fn stdout_line(s: impl Display) {
    let mut out = std::io::stdout().lock();
    if let Err(e) = writeln!(out, "{s}").and_then(|()| out.flush()) {
        if e.kind() == std::io::ErrorKind::BrokenPipe {
            std::process::exit(0);
        }
        eprintln!("error: cannot write the output: {e}");
        std::process::exit(1);
    }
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
