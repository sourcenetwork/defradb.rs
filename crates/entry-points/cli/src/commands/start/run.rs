//! Node run loop and shutdown coordination

use std::time::Duration;

use nuclei::time::timeout;
use tracing::{error, info, warn};

use super::node::Node;
pub use super::purge::RunOutcome;
use crate::error::{Error, Result};

/// How long shutdown waits for the HTTP requests in flight, as long as the
/// network runtime's own drain.
const HTTP_DRAIN: Duration = Duration::from_secs(30);
/// How long shutdown waits for PostgreSQL requests in flight.
#[cfg(feature = "postgres")]
const PG_DRAIN: Duration = Duration::from_secs(30);

/// The process's shutdown signals, listened for once across every run of
/// the node, so a purge's restart keeps them.
pub struct Signals {
    #[cfg(unix)]
    sigint: nuclei::signal::unix::Signal,
    #[cfg(unix)]
    sigterm: nuclei::signal::unix::Signal,
}

impl Signals {
    /// Starts listening for SIGINT and SIGTERM (Ctrl+C off unix).
    pub fn new() -> Result<Self> {
        #[cfg(unix)]
        {
            use nuclei::signal::unix::{signal, SignalKind};
            Ok(Self {
                sigint: signal(SignalKind::interrupt())
                    .map_err(|e| Error::Signal(e.to_string()))?,
                sigterm: signal(SignalKind::terminate())
                    .map_err(|e| Error::Signal(e.to_string()))?,
            })
        }
        #[cfg(not(unix))]
        Ok(Self {})
    }

    /// Waits for the next shutdown signal.
    async fn recv(&mut self) {
        #[cfg(unix)]
        nuclei::select! {
            _ = self.sigint.recv() => info!("Received SIGINT"),
            _ = self.sigterm.recv() => info!("Received SIGTERM"),
        }
        #[cfg(not(unix))]
        match nuclei::signal::ctrl_c().await {
            Ok(()) => info!("Received Ctrl+C"),
            Err(e) => {
                error!(
                    "Failed to listen for Ctrl+C signal: {}. Node may not respond to interrupt signals.",
                    e
                );
                std::future::pending::<()>().await;
            }
        }
    }
}

impl Node {
    /// Run the node until shutdown
    #[doc(hidden)]
    pub async fn run(self) -> Result<()> {
        let mut signals = Signals::new()?;
        self.run_until(&mut signals).await.map(drop)
    }

    /// Run the node until a signal, a crashed server or a purge stops it.
    /// A purge is [`RunOutcome::Purged`] only when the Vera node stopped and
    /// the database closed; a teardown failure ends the run with that error
    /// whether a purge asked for it or not.
    #[doc(hidden)]
    pub async fn run_until(mut self, signals: &mut Signals) -> Result<RunOutcome> {
        info!("DefraDB node started");
        // The first teardown failure, kept so a failed teardown ends the run
        // and a purge wipes only after a clean stop.
        let mut teardown_failure: Option<String> = None;
        let scheme = if self.config.api.tls_enabled() {
            "https"
        } else {
            "http"
        };
        info!("API endpoint: {scheme}://{}", self.config.api.address);

        // Start HTTP server, in its own scope. Its task is awaited below to
        // notice a crash, so it carries no deadline.
        let mut http_task: Option<edge::Task<()>> = if let Some(server) = self.http_server.take() {
            let listener = self.http_listener.take();
            match listener.as_ref().map(std::net::TcpListener::local_addr) {
                Some(Ok(bound)) => info!("Starting HTTP server on {bound}"),
                Some(Err(e)) => info!("Starting HTTP server on the given listener ({e})"),
                None => info!("Starting HTTP server on {}", self.config.api.address),
            }
            Some(
                self.http_scope
                    .edge()
                    .spawn(async move {
                        let served = match listener {
                            Some(listener) => server.serve_on(listener).await,
                            None => server.run().await,
                        };
                        if let Err(e) = served {
                            error!("HTTP server error: {}", e);
                        }
                    })
                    .within(Duration::MAX),
            )
        } else {
            None
        };

        // Start PG wire protocol server
        #[cfg(feature = "postgres")]
        let pg_task: Option<edge::Task<()>> = if let Some(server) = self.pg_server.take() {
            info!(
                "Starting Postgres wire protocol server on {}",
                server.address()
            );
            Some(self.edge.spawn(async move {
                if let Err(e) = server.run().await {
                    error!("PG server error: {}", e);
                }
            }))
        } else {
            None
        };

        // Wait for a shutdown (a signal, a request, a purge) OR an HTTP server crash
        let http_crashed = match &mut http_task {
            Some(task) => {
                nuclei::select! {
                    _ = self.shutdown_rx.recv() => false,
                    _ = signals.recv() => false,
                    result = task => {
                        match result {
                            Ok(()) => {
                                error!("HTTP server exited unexpectedly");
                            }
                            Err(edge::EdgeError::Panicked(e)) => {
                                error!("HTTP server panicked: {}", e);
                            }
                            Err(e) => {
                                error!("HTTP server task failed: {}", e);
                            }
                        }
                        true
                    }
                }
            }
            None => {
                nuclei::select! {
                    _ = self.shutdown_rx.recv() => {},
                    _ = signals.recv() => {},
                }
                false
            }
        };

        if let Some(tasks) = &self.p2p_tasks {
            tasks.peer.stop_serving();
        }
        // Peers' calls have the time HTTP requests have, not more after them.
        let peer_calls = self.p2p_tasks.as_ref().map(|tasks| {
            let peer = tasks.peer.clone();
            self.edge.spawn(async move { peer.drain_calls().await })
        });
        if http_crashed {
            info!("Initiating shutdown due to HTTP server failure...");
            #[cfg(feature = "postgres")]
            if let Some(task) = pg_task {
                task.abort();
            }
        } else {
            info!("Shutting down DefraDB node...");
            #[cfg(feature = "postgres")]
            {
                let http_scope = &self.http_scope;
                let pg_scope = &self.pg_scope;
                let (http_stopped, pg_stopped) = nuclei::join!(
                    async {
                        let Some(task) = http_task else {
                            return true;
                        };
                        info!("Stopping HTTP server...");
                        let drained = http_scope.drain(HTTP_DRAIN).await;
                        if drained.is_complete() {
                            info!("HTTP server stopped");
                            true
                        } else {
                            task.abort();
                            warn!(
                                remaining = drained.remaining,
                                timeout_secs = HTTP_DRAIN.as_secs(),
                                "HTTP requests still running at the shutdown deadline were stopped"
                            );
                            false
                        }
                    },
                    async {
                        let Some(task) = pg_task else {
                            return true;
                        };
                        info!("Stopping PG server...");
                        let drained = pg_scope.drain(PG_DRAIN).await;
                        if drained.is_complete() {
                            info!("PG server stopped");
                            true
                        } else {
                            task.abort();
                            warn!(
                                remaining = drained.remaining,
                                timeout_secs = PG_DRAIN.as_secs(),
                                "PostgreSQL requests still running at the shutdown deadline were stopped"
                            );
                            false
                        }
                    }
                );
                if !(http_stopped && pg_stopped) {
                    warn!("Some HTTP or PostgreSQL requests were stopped at the shutdown deadline");
                }
            }
            #[cfg(not(feature = "postgres"))]
            if let Some(task) = http_task {
                info!("Stopping HTTP server...");
                let drained = self.http_scope.drain(HTTP_DRAIN).await;
                if drained.is_complete() {
                    info!("HTTP server stopped");
                } else {
                    task.abort();
                    warn!(
                        remaining = drained.remaining,
                        timeout_secs = HTTP_DRAIN.as_secs(),
                        "HTTP requests still running at the shutdown deadline were stopped"
                    );
                }
            }
        }

        if let Some(drained) = peer_calls {
            let _ = drained.await;
        }

        if let Some(sharing) = self.compiled_query_sharing.take() {
            sharing.stopped().await;
        }
        let mut compiled_queries = None;
        if let Some(queries) = self.compiled_queries.take() {
            let (runtime, task) = queries.into_task();
            if let Some(task) = task {
                task.abort();
                let _ = timeout(std::time::Duration::from_secs(1), task.ended()).await;
            }
            compiled_queries = Some(runtime);
        }

        if let Some(task) = self.downsample_task.take() {
            info!("Stopping downsample worker...");
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        if let Some(task) = self.vector_rebuild_task.take() {
            info!("Stopping vector index rebuild worker...");
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        if let Some(task) = self.deferred_index_task.take() {
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        #[cfg(feature = "vera")]
        if let Some(task) = self.refused_create_cleanup.take() {
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        if let Some(task) = self.txn_cleanup_task.take() {
            info!("Stopping transaction idle cleanup worker...");
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        if let Some(task) = self.peer_txn_cleanup_task.take() {
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        if let Some(task) = self.owed_drainer.take() {
            info!("Stopping ACP owed-change drainer...");
            task.abort();
            let _ = timeout(std::time::Duration::from_secs(1), task).await;
        }

        // Shutdown P2P first
        if let Some(tasks) = self.p2p_tasks.take() {
            info!("Stopping P2P background tasks...");
            tasks.peer.shutdown().await;
            info!("P2P background tasks stopped");
        }

        // The servers and P2P have stopped, so nothing asks for an access
        // decision any more: the Vera node stops, up to its deadline.
        // A purge wipes only after a clean stop: the first failure is kept.
        #[cfg(feature = "embedded-vera")]
        if let Some(vera) = self.embedded_vera.take() {
            info!("Stopping embedded Vera node...");
            match vera.stop().await {
                Ok(()) => info!("Embedded Vera node stopped"),
                Err(e) => {
                    warn!("Embedded Vera node did not stop cleanly: {}", e);
                    teardown_failure
                        .get_or_insert_with(|| format!("the embedded Vera node did not stop: {e}"));
                }
            }
        }

        // Nothing reaches the data path any more: the pool finishes what it
        // admitted and stops, then the store closes. The runtime is dropped
        // after this returns, outside any async context.
        info!("Stopping the worker pool and closing the database...");
        if let Err(e) = self.database.close().await {
            warn!("Database close encountered an issue: {}", e);
            teardown_failure.get_or_insert_with(|| format!("the database did not close: {e}"));
        }

        // After the pool stopped, so a round that outlasted the wait above has ended: the close is
        // refused while one holds the cache (#5441). It happens here, before the drop, so a purge
        // that restarts in this process finds the directory free.
        if let Some(runtime) = compiled_queries {
            if let Err(error) = runtime.close() {
                warn!("Compiled queries did not close: {error}");
                teardown_failure
                    .get_or_insert_with(|| format!("the compiled queries did not close: {error}"));
            }
        }

        defra_core::signing::clear_identity_store();
        info!("DefraDB node shutdown complete");
        super::purge::outcome(self.purge.requested(), teardown_failure, &self.wipe_target)
    }
}
