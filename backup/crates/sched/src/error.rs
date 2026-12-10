use std::fmt;

/// Errors from scheduling functions.
#[derive(Debug, Clone, PartialEq)]
pub enum SchedError {
    /// The IANA time zone name is unknown to the bundled tz database.
    InvalidTimezone { name: String },
    /// The day start hour is not in `0..=23`.
    InvalidDayStartHour { hour: u8 },
    /// A timestamp or day number is outside the supported range.
    TimeOutOfRange,
    /// FSRS parameters are invalid (wrong length or not finite).
    InvalidParameters { reason: String },
    /// Desired retention is not in `0.7..=0.99`.
    InvalidDesiredRetention { value: f32 },
    /// A study option is out of its range.
    InvalidOption {
        option: &'static str,
        message: String,
    },
    /// The optimizer needs more reviews than the history has.
    NotEnoughReviews { have: u32, need: u32 },
    /// An error reported by fsrs-rs.
    Fsrs { message: String },
    /// A [`crate::Schedule`] whose fields do not fit together
    /// ([`crate::Schedule::validate`]).
    InvalidSchedule { message: String },
}

impl fmt::Display for SchedError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidTimezone { name } => write!(f, "unknown time zone: {name}"),
            Self::InvalidDayStartHour { hour } => {
                write!(f, "day start hour must be 0 to 23, got {hour}")
            }
            Self::TimeOutOfRange => write!(f, "time is out of the supported range"),
            Self::InvalidParameters { reason } => write!(
                f,
                "invalid FSRS parameters ({reason}); leave them empty for the defaults, or run the optimizer"
            ),
            Self::InvalidDesiredRetention { value } => {
                write!(f, "desired retention must be 0.70 to 0.99, got {value}")
            }
            Self::InvalidOption { option, message } => write!(f, "{option}: {message}"),
            Self::NotEnoughReviews { have, need } => {
                write!(
                    f,
                    "the optimizer needs {need} reviews, the history has {have}"
                )
            }
            Self::Fsrs { message } => write!(f, "FSRS error: {message}"),
            Self::InvalidSchedule { message } => write!(f, "invalid schedule: {message}"),
        }
    }
}

impl std::error::Error for SchedError {}

impl From<fsrs::FSRSError> for SchedError {
    fn from(err: fsrs::FSRSError) -> Self {
        Self::Fsrs {
            message: err.to_string(),
        }
    }
}
