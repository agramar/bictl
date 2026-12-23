use std::fmt;

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug)]
pub enum Error {
    /// Wrong or missing arguments: exit code 2.
    Usage(String),
    /// Not signed in, or credentials rejected: exit code 3.
    Auth(String),
    /// The server answered with an error: exit code 1.
    Api { status: u16, code: String, summary: String, detail: String },
    /// Everything else: exit code 1.
    Other(String),
}

impl Error {
    pub fn exit_code(&self) -> u8 {
        match self {
            Error::Usage(_) => 2,
            Error::Auth(_) | Error::Api { status: 401, .. } => 3,
            _ => 1,
        }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Usage(m) | Error::Auth(m) | Error::Other(m) => f.write_str(m),
            Error::Api { status, code, summary, detail } => {
                let parts: Vec<&str> = [summary.as_str(), detail.as_str()].into_iter().filter(|s| !s.is_empty()).collect();
                let message = if parts.is_empty() { "the server rejected the request".into() } else { parts.join(": ") };
                write!(f, "{message} (HTTP {status}")?;
                if !code.is_empty() {
                    write!(f, ", code {code}")?;
                }
                f.write_str(")")
            }
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(e.to_string())
    }
}

impl From<serde_json::Error> for Error {
    fn from(e: serde_json::Error) -> Self {
        Error::Other(e.to_string())
    }
}
