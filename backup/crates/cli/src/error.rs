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
        let kind = match e {
            E::Deck(r) => return r.into(),
            E::Sqlite(sq) | E::Sync(inza_core::sync::Error::Sqlite(sq)) => return storage(&sq),
            // The core prefixes these for logs; the CLI shows the plain
            // sentence.
            E::NotFound(s) => return not_found(&s),
            E::Invalid(s) => return Error::new("invalid", s),
            E::Decode(_) => "decode",
            E::Sync(_) => "sync",
            E::Sched(_) => "scheduler",
            E::Render(_) => "render",
            E::Io(_) => "io",
            E::NothingToUndo => "nothing_to_undo",
            E::UndoBlocked => "undo_blocked",
        };
        Error::new(kind, e.to_string())
    }
}

impl From<inza_core::sync::Error> for Error {
    fn from(e: inza_core::sync::Error) -> Error {
        inza_core::Error::from(e).into()
    }
}

/// `not found: <what>`, with the command that lists what exists.
fn not_found(what: &str) -> Error {
    let hint = match what.split_once(' ').map(|(kind, _)| kind) {
        Some("deck") => "; `inza deck list` lists the decks",
        Some("note") => {
            "; `inza note list DECK` lists a deck's notes (a note key is `<deck>:<note>`)"
        }
        Some("card") => {
            "; `inza card list` lists the cards (a card ID is `<deck>:<note>:<variant>`, and the forward card's ends in `:`)"
        }
        _ => "",
    };
    Error::new("not_found", format!("not found: {what}{hint}"))
}

/// A local store error, with what to do for the ones a person can fix.
pub fn storage(e: &rusqlite::Error) -> Error {
    use rusqlite::ErrorCode as C;
    let message = match e.sqlite_error_code() {
        Some(C::DatabaseBusy | C::DatabaseLocked) => {
            "the local store is busy: another inza command or app is changing it; try again when it ends".to_string()
        }
        Some(C::ReadOnly) => {
            "the local store is read-only: check that you can write to the profile directory and its inza.sqlite".to_string()
        }
        Some(C::DiskFull) => "the disk is full: the change was not saved".to_string(),
        Some(C::NotADatabase) => {
            "inza.sqlite in the profile directory is not an inza store: move it away, or use another --profile".to_string()
        }
        Some(C::DatabaseCorrupt) => {
            "inza.sqlite in the profile directory is damaged: move it away (with its -wal and -shm files); then `inza sync` gets back what this profile synced, and changes that were not synced stay in the moved file".to_string()
        }
        _ => format!("sqlite: {e}"),
    };
    Error::new("storage", message)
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
