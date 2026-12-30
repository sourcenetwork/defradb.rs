mod bridge;
mod encode;
pub mod error;
mod handler;
mod metadata;
mod types;
pub mod wire;

use std::net::SocketAddr;
use std::pin::pin;
use std::sync::Arc;

use edge::{Edge, TaskSet};
use net::tls::TlsAcceptor;
use nuclei::net::TcpListener;
use query::{CollectionProvider, QueryExecutor};
use tracing::{error, info};

use handler::{DefraHandlerFactory, DefraQueryHandler};

/// The ALPN protocol PostgreSQL clients offer on a direct TLS connection.
pub const POSTGRES_ALPN: &[u8] = b"postgresql";

pub use error::{PgCompatError, Result};
pub use handler::SchemaManager;

/// Working memory available to one SQL join, in bytes.
pub const DEFAULT_JOIN_MEMORY_BYTES: usize = 64 * 1024 * 1024;

/// Postgres wire protocol compatibility server for DefraDB.
///
/// Accepts psql connections and translates SQL queries to GraphQL,
/// executing them through the existing query engine.
pub struct PgServer {
    address: SocketAddr,
    handler: DefraQueryHandler,
    edge: Edge,
    tls: Option<TlsAcceptor>,
    require_tls: bool,
}

impl PgServer {
    /// The maximum number of live connections per listener, including startup.
    pub const MAX_CONNECTIONS: usize = 64;

    /// A server whose connections run on `edge`.
    pub fn new(
        address: SocketAddr,
        executor: Arc<dyn QueryExecutor>,
        collections: Arc<dyn CollectionProvider>,
        schema_manager: Option<Arc<dyn SchemaManager>>,
        edge: Edge,
    ) -> Self {
        Self {
            address,
            handler: DefraQueryHandler::new(executor, collections, schema_manager),
            edge,
            tls: None,
            require_tls: false,
        }
    }

    /// Serve TLS on this endpoint using the certificate chain and private key
    /// at `cert` and `key`. Clients may upgrade with an SSLRequest or start
    /// TLS directly.
    pub async fn with_tls(
        self,
        cert: impl AsRef<std::path::Path>,
        key: impl AsRef<std::path::Path>,
    ) -> Result<Self> {
        let config = net::tls::server_config_from_pem(cert, key, &self.edge).await?;
        Ok(self.with_tls_config(config))
    }

    /// Serve TLS using an already built server configuration, advertising
    /// the `postgresql` ALPN protocol that libpq requires on direct TLS.
    /// Clients that offer no ALPN still connect.
    pub fn with_tls_config(mut self, config: Arc<net::tls::ServerConfig>) -> Self {
        let mut config = Arc::unwrap_or_clone(config);
        config.alpn_protocols = vec![POSTGRES_ALPN.to_vec()];
        self.tls = Some(TlsAcceptor::from(Arc::new(config)));
        self
    }

    /// Refuse plaintext clients when true. TLS must also be configured with
    /// [`with_tls`](Self::with_tls).
    pub fn require_tls(mut self, required: bool) -> Self {
        self.require_tls = required;
        self
    }

    /// Limit each join on this listener independently, including its result rows.
    pub fn with_join_memory_bytes(mut self, bytes: usize) -> Self {
        self.handler.join_memory_bytes = bytes;
        self
    }

    pub fn address(&self) -> SocketAddr {
        self.address
    }

    /// Runs the PG wire protocol server, accepting connections until its
    /// edge stops accepting. Each connection finishes the message in
    /// progress and closes, an idle one at once, and the server returns once
    /// they have.
    pub async fn run(self) -> Result<()> {
        if self.require_tls && self.tls.is_none() {
            return Err(PgCompatError::TlsRequiredWithoutCertificate);
        }
        let listener = TcpListener::bind(self.address).await?;
        info!(
            "Postgres wire protocol server listening on {}",
            self.address
        );

        let auth = Arc::new(handler::auth::DIDAuthHandler::new(self.address.to_string()));
        let mut connections = TaskSet::new(self.edge.clone());
        let mut closing = pin!(self.edge.closing());
        loop {
            let accepted = nuclei::select! {
                biased;
                () = closing.as_mut() => break,
                Some(_) = connections.join_next() => continue,
                accepted = listener.accept() => accepted,
            };
            let (socket, peer) = accepted?;
            // Reap completed tasks first. This loop is the only task producer.
            if connections.len() >= Self::MAX_CONNECTIONS {
                tracing::debug!(%peer, "Postgres connection limit reached");
                continue;
            }
            info!("PG connection from {}", peer);

            let factory =
                DefraHandlerFactory::new(Arc::new(self.handler.for_connection()), auth.clone());
            let edge = self.edge.clone();
            let tls = self.tls.clone();
            let require_tls = self.require_tls;
            connections.spawn(async move {
                if let Err(e) =
                    wire::serve_with_tls(socket, peer, factory, edge, tls, require_tls).await
                {
                    error!("PG connection error from {}: {}", peer, e);
                }
            });
        }
        while connections.join_next().await.is_some() {}
        Ok(())
    }
}
