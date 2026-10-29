//! The one error type of the CLI. Every failure has a stable `kind` (the
//! same kinds as the FFI and WASM surfaces for core errors), a message that
//! says what to do, and, for deck format errors, the validator's problems.

use std::fmt;
use std::path::Path;

use inza_core::deck::{Problem, Report};
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Error {
    pub kind: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub problems: Vec<Problem>,
}

pub type Result<T = (), E = Error> = std::result::Result<T, E>;

impl Error {
    pub fn new(kind: &'static str, message: impl Into<String>) -> Error {
        Error {
            kind,
            message: message.into(),
            problems: Vec::new(),
        }
    }

    /// The request cannot work as given; the message says what to change.
    pub fn usage(message: impl Into<String>) -> Error {
        Error::new("usage", message)
    }

    /// A file could not be read or written.
    pub fn io(path: &Path, e: impl fmt::Display) -> Error {
        Error::new("io", format!("{}: {e}", path.display()))
    }

    /// The server could not be reached, or answered with an error.
    pub fn network(message: impl Into<String>) -> Error {
        Error::new("network", message)
    }

    /// The sign-in is missing, expired, or refused.
    pub fn auth(message: impl Into<String>) -> Error {
        Error::new("auth", message)
    }

    /// Adds what had happened before the error.
    pub fn context(mut self, c: impl fmt::Display) -> Error {
        self.message = format!("{} ({c})", self.message);
        self
    }
}

impl From<Report> for Error {
    fn from(r: Report) -> Error {
        let n = r.problems.len();
        Error {
            kind: "deck",
            message: format!(
                "{n} deck format problem{} (`inza help` has the rules)",
                if n == 1 { "" } else { "s" }
            ),
            problems: r.problems,
        }
    }
}

impl From<inza_core::Error> for Error {
    fn from(e: inza_core::Error) -> Error {
        use inza_core::Error as E;
        if let E::Deck(r) = e {
            return r.into();
        }
        let kind = match &e {
            E::Deck(_) => "deck",
            E::NotFound(_) => "not_found",
            E::Invalid(_) => "invalid",
            E::Decode(_) => "decode",
            E::Sync(_) => "sync",
            E::Sched(_) => "scheduler",
            E::Render(_) => "render",
            E::Sqlite(_) => "storage",
            E::NothingToUndo => "nothing_to_undo",
        };
        let message = match &e {
            // The core prefixes these for logs; the CLI shows the plain
            // sentence.
            E::NotFound(s) => format!("not found: {s}"),
            E::Invalid(s) => s.clone(),
            other => other.to_string(),
        };
        Error::new(kind, message)
    }
}

impl fmt::Display for Error {
    /// The problems, one per paragraph with its fix, then the message.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for p in &self.problems {
            writeln!(f, "{p}\n")?;
        }
        f.write_str(&self.message)
    }
}
