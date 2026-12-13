//! HTTPS configuration.

use std::path::Path;
use std::sync::Arc;

use edge::Edge;
use net::tls::{ServerConfig, TlsAcceptor};

/// A validated TLS certificate chain and matching private key.
pub struct TlsConfig(Arc<ServerConfig>);

impl TlsConfig {
    /// Load PEM files before starting the server, reading them on a blocking
    /// thread of `edge`. Invalid or mismatched keys are rejected rather than
    /// falling back to plaintext.
    pub async fn from_pem_file(
        cert: impl AsRef<Path>,
        key: impl AsRef<Path>,
        edge: &Edge,
    ) -> crate::Result<Self> {
        let mut config = Arc::unwrap_or_clone(
            net::tls::server_config_from_pem(cert, key, edge)
                .await
                .map_err(|error| {
                    crate::HttpError::Operation(format!("TLS configuration: {error}"))
                })?,
        );
        // The HTTP API speaks HTTP/2 or HTTP/1.1 by ALPN when built with
        // `http2`, otherwise HTTP/1.1; the hub's carriers have no ALPN, since
        // pinc frames the stream after the upgrade.
        #[cfg(feature = "http2")]
        {
            config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        }
        #[cfg(not(feature = "http2"))]
        {
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
        }
        Ok(Self(Arc::new(config)))
    }

    pub(crate) fn acceptor(self) -> TlsAcceptor {
        TlsAcceptor::from(self.0)
    }
}
