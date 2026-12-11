//! The network crate's error boundary.

/// A failure reported by a public network operation.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[cfg(feature = "connect")]
    #[error(transparent)]
    Connect(#[from] crate::ConnectError),
    #[cfg(feature = "client")]
    #[error(transparent)]
    Http(#[from] crate::http::Error),
    #[cfg(feature = "grpc")]
    #[error(transparent)]
    Grpc(#[from] crate::grpc::Error),
    #[error(transparent)]
    Tls(#[from] crate::tls::TlsError),
}

#[cfg(feature = "client")]
impl Error {
    /// The HTTP cause, when the HTTP client produced this failure.
    pub fn http(&self) -> Option<&crate::http::Error> {
        match self {
            Self::Http(cause) => Some(cause),
            _ => None,
        }
    }

    /// Whether the HTTP request ran past its deadline.
    pub fn is_timeout(&self) -> bool {
        self.http().is_some_and(crate::http::Error::is_timeout)
    }

    /// Whether the HTTP connection could not be established.
    pub fn is_connect(&self) -> bool {
        self.http().is_some_and(crate::http::Error::is_connect)
    }

    /// Whether the server answered with an HTTP error status.
    pub fn is_status(&self) -> bool {
        self.http().is_some_and(crate::http::Error::is_status)
    }

    /// Whether the HTTP request or client could not be built.
    pub fn is_builder(&self) -> bool {
        self.http().is_some_and(crate::http::Error::is_builder)
    }

    /// The HTTP error status, when the server supplied one.
    pub fn status(&self) -> Option<crate::http::StatusCode> {
        self.http().and_then(crate::http::Error::status)
    }
}

/// A result at a public network boundary.
pub type Result<T> = std::result::Result<T, Error>;
