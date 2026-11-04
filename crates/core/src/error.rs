use std::fmt;

/// Errors of core operations.
#[derive(Debug)]
pub enum Error {
    /// The record does not exist (or is deleted).
    NotFound(String),
    /// The request is not valid (bad ID, wrong note type, ...).
    Invalid(String),
    /// A note or package breaks the deck format rules. Every problem is
    /// listed, with its fix.
    Deck(inza_deck::Report),
    /// A stored value has the wrong shape.
    Decode(String),
    Sync(inza_sync::Error),
    Sched(inza_sched::SchedError),
    Render(inza_render::RenderError),
    Sqlite(rusqlite::Error),
    /// Reading or writing a file (export, import of a changed file).
    Io(std::io::Error),
    /// Nothing to undo.
    NothingToUndo,
    /// [`Store::undo_own`](crate::Store::undo_own): another connection
    /// changed the store after this connection's last change, so nothing
    /// was undone.
    UndoBlocked,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::NotFound(s) => write!(f, "not found: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
            Error::Deck(r) => write!(f, "{r}"),
            Error::Decode(s) => write!(f, "decode: {s}"),
            Error::Sync(e) => write!(f, "sync: {e}"),
            Error::Sched(e) => write!(f, "scheduler: {e}"),
            Error::Render(e) => write!(f, "render: {e}"),
            Error::Sqlite(e) => write!(f, "sqlite: {e}"),
            Error::Io(e) => write!(f, "{e}"),
            Error::NothingToUndo => write!(f, "nothing to undo"),
            Error::UndoBlocked => write!(
                f,
                "not undone: another program or a sync changed this account after your last change here"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<inza_sync::Error> for Error {
    fn from(e: inza_sync::Error) -> Self {
        match e {
            inza_sync::Error::Rejected(m) => Error::Invalid(m),
            e => Error::Sync(e),
        }
    }
}

impl From<inza_sched::SchedError> for Error {
    fn from(e: inza_sched::SchedError) -> Self {
        Error::Sched(e)
    }
}

impl From<inza_render::RenderError> for Error {
    fn from(e: inza_render::RenderError) -> Self {
        Error::Render(e)
    }
}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

impl From<inza_deck::Report> for Error {
    fn from(r: inza_deck::Report) -> Self {
        Error::Deck(r)
    }
}

pub(crate) fn invalid(s: impl Into<String>) -> Error {
    Error::Invalid(s.into())
}

pub(crate) fn not_found(s: impl Into<String>) -> Error {
    Error::NotFound(s.into())
}
