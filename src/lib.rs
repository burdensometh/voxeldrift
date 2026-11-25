#![forbid(unsafe_code)]

pub mod audit;
pub mod index;
pub mod octants;
pub mod package;
pub mod palette;
pub mod projection;
pub mod tiles;

use std::error::Error as StdError;
use std::fmt;
use std::io;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    Io(io::Error),
    Format(String),
    Contract(String),
    Budget { needed: u64, remaining: u64 },
}

impl Error {
    pub fn format(message: impl Into<String>) -> Self {
        Self::Format(message.into())
    }

    pub fn contract(message: impl Into<String>) -> Self {
        Self::Contract(message.into())
    }

    pub fn is_local_damage(&self) -> bool {
        matches!(self, Self::Format(_))
            || matches!(self, Self::Io(error) if error.kind() == io::ErrorKind::UnexpectedEof)
    }

    pub fn is_budget(&self) -> bool {
        matches!(self, Self::Budget { .. })
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => write!(f, "I/O: {error}"),
            Self::Format(message) => write!(f, "archive: {message}"),
            Self::Contract(message) => write!(f, "request: {message}"),
            Self::Budget { needed, remaining } => {
                write!(f, "read budget: need {needed} bytes, {remaining} remain")
            }
        }
    }
}

impl StdError for Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}
