use serde::{Deserialize, Serialize};
use std::{fmt, io};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[non_exhaustive]
pub enum Errc {
    #[default]
    Unknown,
    InvalidArgument,
    Parse,
    Io,
    NotFound,
    AlreadyExists,
    PermissionDenied,
    Timeout,
    Cancelled,
    Unsupported,
    Internal,
    Busy,
    Locked,
    Closed,
    Conflict,
    Corrupt,
    Protocol,
    Rejected,
    Auth,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Error {
    pub code: Errc,
    pub message: String,
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Self {
        use io::ErrorKind::*;
        let code = match e.kind() {
            NotFound => Errc::NotFound,
            AlreadyExists => Errc::AlreadyExists,
            PermissionDenied => Errc::PermissionDenied,
            TimedOut => Errc::Timeout,
            InvalidInput => Errc::InvalidArgument,
            InvalidData | UnexpectedEof => Errc::Parse,
            Unsupported => Errc::Unsupported,
            BrokenPipe | ConnectionReset | ConnectionAborted | NotConnected => Errc::Closed,
            _ => Errc::Io,
        };
        err(code, e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        err(if e.is_io() { Errc::Io } else { Errc::Parse }, e.to_string())
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(&self.message) }
}

impl std::error::Error for Error {}

impl Errc {
    pub fn reject_if(self, rejected: bool, message: &'static str) -> Result<()> {
        if rejected { fail(self, message) } else { Ok(()) }
    }
}

pub fn err(code: Errc, message: impl Into<String>) -> Error {
    Error { code, message: message.into() }
}

pub fn fail<T>(code: Errc, message: impl Into<String>) -> Result<T> {
    Err(err(code, message))
}

#[macro_export]
macro_rules! ensure {
    ($condition:expr, $code:expr, $($msg:tt)+) => {
        if !$condition { return $crate::error::fail($code, format!($($msg)+)); }
    };
}

pub trait Context<T> {
    fn context(self, what: impl fmt::Display) -> Result<T>;
    fn with_context<D: fmt::Display>(self, what: impl FnOnce() -> D) -> Result<T>;
}

impl<T, E: Into<Error>> Context<T> for Result<T, E> {
    fn context(self, what: impl fmt::Display) -> Result<T> {
        self.with_context(|| what)
    }

    fn with_context<D: fmt::Display>(self, what: impl FnOnce() -> D) -> Result<T> {
        self.map_err(|e| {
            let e = e.into();
            err(e.code, format!("{}: {e}", what()))
        })
    }
}

pub trait OrCode<T> {
    fn or_code(self, code: Errc) -> Result<T>;
}

impl<T, E: fmt::Display> OrCode<T> for Result<T, E> {
    fn or_code(self, code: Errc) -> Result<T> {
        self.map_err(|e| err(code, e.to_string()))
    }
}
