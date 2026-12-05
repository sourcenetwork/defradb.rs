//! Typed causes of a client connection failure.

use std::sync::Arc;

/// Why a client socket, TLS session or proxy tunnel could not be opened.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ConnectError {
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Tls(#[from] crate::tls::TlsError),
    #[error(transparent)]
    ServerName(#[from] rustls::pki_types::InvalidDnsNameError),
    // hyper-util exposes the tunnel's error through a private module.
    #[error("{source}")]
    Proxy {
        #[source]
        #[cfg_attr(
            dylint_lib = "defra_code_shape",
            expect(
                erased_error_signature,
                reason = "hyper-util does not export its concrete proxy TunnelError"
            )
        )]
        source: crate::BoxError,
    },
    #[error("{0}")]
    Configuration(Arc<str>),
}
