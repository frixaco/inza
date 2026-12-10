use std::fmt;

/// Errors of the sync crate.
#[derive(Debug)]
pub enum Error {
    /// Bytes that are not valid CBOR, or CBOR with the wrong shape.
    Decode(String),
    /// A value that breaks a protocol rule (size limit, unknown kind, ...).
    Invalid(String),
    /// The validator refused a local commit (the server would reject it).
    Rejected(String),
    /// SQLite error on a device.
    Sqlite(rusqlite::Error),
    /// Error of a server or object storage backend.
    Storage(String),
    /// A crash injected by a test or the simulation. The current transaction
    /// is rolled back.
    Crash(&'static str),
    /// The request did not reach the server, or the response was lost.
    Network(String),
    /// The server answered with an HTTP error status (426, 429, 413, 500, ...).
    Http {
        status: u16,
        retry_after_ms: Option<u64>,
    },
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Decode(s) => write!(f, "decode error: {s}"),
            Error::Invalid(s) => write!(f, "invalid: {s}"),
            Error::Rejected(s) => write!(f, "{s}"),
            Error::Sqlite(e) => write!(f, "sqlite: {e}"),
            Error::Storage(s) => write!(f, "storage: {s}"),
            Error::Crash(p) => write!(f, "injected crash at {p}"),
            Error::Network(s) => write!(f, "network: {s}"),
            Error::Http { status, .. } => write!(f, "http status {status}"),
        }
    }
}

impl std::error::Error for Error {}

impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Error::Sqlite(e)
    }
}

pub(crate) fn decode_err(s: impl Into<String>) -> Error {
    Error::Decode(s.into())
}
