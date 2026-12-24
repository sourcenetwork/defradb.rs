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
use nuclei::net::TcpListener;
use query::{CollectionProvider, QueryExecutor};
use tracing::{error, info};

use handler::{DefraHandlerFactory, DefraQueryHandler};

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
        }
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
        let listener = TcpListener::bind(self.address).await?;
        info!(
            "Postgres wire protocol server listening on {}",
            self.address
        );

        let factory = Arc::new(DefraHandlerFactory::new(
            Arc::new(self.handler),
            self.address.to_string(),
        ));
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

            let factory = factory.clone();
            let edge = self.edge.clone();
            connections.spawn(async move {
                if let Err(e) = wire::serve(socket, peer, factory, edge).await {
                    error!("PG connection error from {}: {}", peer, e);
                }
            });
        }
        while connections.join_next().await.is_some() {}
        Ok(())
    }
}
