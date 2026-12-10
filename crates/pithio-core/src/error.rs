//! Why shortening an output failed. Every entry point then passes the output through unchanged.

use crate::formats::value::ValErr;
use std::fmt;

#[derive(Debug)]
/// A failure while shortening one output: an input a rule cannot handle (a malformed CSV, a value Python would
/// reject), or an original that could not be stored for recovery.
pub enum Error {
    Input(String),
    Store(std::io::Error),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Input(m) => f.write_str(m),
            Error::Store(e) => write!(f, "store: {e}"),
        }
    }
}

impl Error {
    /// A short label for the usage meter: the kind of failure and the start of the engine's own message, cut at the
    /// first quote and with digits as `#`, so it never carries text from the output.
    pub fn label(&self) -> String {
        let clean = |m: &str| -> String {
            m.chars()
                .take_while(|c| !matches!(c, '"' | '\'' | '`' | '\n'))
                .take(60)
                .map(|c| if c.is_ascii_digit() { '#' } else { c })
                .collect::<String>()
                .trim()
                .to_string()
        };
        match self {
            Error::Input(m) => format!("error(input: {})", clean(m)),
            Error::Store(e) => format!("error(store: {:?})", e.kind()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Input(_) => None,
            Error::Store(e) => Some(e),
        }
    }
}

impl From<ValErr> for Error {
    fn from(e: ValErr) -> Self {
        Error::Input(e.0)
    }
}
