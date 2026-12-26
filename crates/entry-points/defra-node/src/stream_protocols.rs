//! Embedder stream-handler construction with the serving node's context.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Weak};

use async_trait::async_trait;
use defra_pinc::{InboundStream, PeerId, StreamHandler, StreamProtocol, StreamRegistration};
use query::{QueryExecutor, QueryRequest, QueryResponse};
use regolith::sync::Atom;

use crate::request_path::RequestPath;

#[cfg(test)]
#[path = "../tests/unit/pending_stream.rs"]
mod tests;

const STOPPED: &str = "the node is shutting down";

/// Marks the node stopped when the node is dropped, so a handle a handler
/// still holds refuses requests even when the node was never shut down.
pub(crate) struct StopOnDrop {
    pub(crate) stopped: Arc<AtomicBool>,
    pub(crate) peer: Weak<crate::ManagedP2PSystem>,
}

impl Drop for StopOnDrop {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        // An embedder may retain p2p_system() beyond the node's lifetime.
        if let Some(peer) = self.peer.upgrade() {
            peer.close_scope();
        }
    }
}

/// A weak-backed handle to a live node's request path.
///
/// Obtain one from [`StreamContext::node`]. It does not keep the node alive;
/// do not retain an `Arc<Node>` in a stream handler, because the node owns the
/// endpoint that owns the handler. A retained handle does keep clones of the
/// node's query executor and request scope, and the worker pool and database
/// handles behind them, until it is dropped, so a handler takes
/// `context.node()` per stream and lets it go when the stream ends.
///
/// Queries run as the node: a request that names no identity runs under the
/// node's own identity, with no trace of the peer that opened the stream. A
/// handler that runs a remote peer's request sets [`QueryRequest::identity`]
/// to the authenticated peer's identity before calling
/// [`execute_request`](Self::execute_request). Setting only the request
/// context does not override the node's identity.
pub struct NodeHandle {
    runner: Arc<dyn QueryExecutor>,
    node_signs: bool,
    node_identity_did: Option<String>,
    node_query_identity: Option<identity::Did>,
    requests: Option<edge::Edge>,
    shutdown: Arc<AtomicBool>,
    local_peer_id: PeerId,
}

impl NodeHandle {
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn new(
        runner: Arc<dyn QueryExecutor>,
        node_signs: bool,
        node_identity_did: Option<String>,
        node_query_identity: Option<identity::Did>,
        requests: Option<edge::Edge>,
        shutdown: Arc<AtomicBool>,
        local_peer_id: PeerId,
    ) -> Self {
        Self {
            runner,
            node_signs,
            node_identity_did,
            node_query_identity,
            requests,
            shutdown,
            local_peer_id,
        }
    }

    /// Whether the node has started shutting down or has been dropped.
    pub fn is_shutdown(&self) -> bool {
        self.shutdown.load(Ordering::SeqCst)
    }

    /// Execute a GraphQL query or mutation through the node's request path.
    pub async fn execute(&self, query_str: &str) -> QueryResponse {
        self.execute_request(QueryRequest::new(query_str)).await
    }

    /// Execute a prepared request through the node's request path. A request
    /// with no identity runs as the node.
    pub async fn execute_request(&self, request: QueryRequest) -> QueryResponse {
        if self.is_shutdown() {
            return QueryResponse::error(STOPPED);
        }
        self.request_path().execute(request, None).await
    }

    pub(crate) fn local_peer_id(&self) -> &PeerId {
        &self.local_peer_id
    }

    fn request_path(&self) -> RequestPath<'_> {
        RequestPath {
            runner: &self.runner,
            node_signs: self.node_signs,
            node_identity_did: self.node_identity_did.as_deref(),
            node_query_identity: self.node_query_identity.as_ref(),
            requests: self.requests.as_ref(),
        }
    }
}

/// What the node gives a stream handler when it is built.
#[derive(Clone)]
pub struct StreamContext {
    node: Weak<NodeHandle>,
    local_peer_id: PeerId,
}

impl StreamContext {
    pub(crate) fn new(node: Weak<NodeHandle>, local_peer_id: PeerId) -> Self {
        Self {
            node,
            local_peer_id,
        }
    }

    /// A handle to the serving node, or `None` once it is shutting down or
    /// has been dropped.
    pub fn node(&self) -> Option<Arc<NodeHandle>> {
        self.node.upgrade().filter(|node| !node.is_shutdown())
    }

    /// The serving node's peer ID.
    pub fn local_peer_id(&self) -> &PeerId {
        &self.local_peer_id
    }
}

type InstalledHandler = Arc<Atom<Option<Arc<dyn StreamHandler>>>>;

pub(crate) struct PendingStreamHandler {
    handler: InstalledHandler,
}

impl PendingStreamHandler {
    fn new() -> Self {
        Self {
            handler: Arc::new(Atom::new(None)),
        }
    }

    fn install(&self, handler: Arc<dyn StreamHandler>) {
        self.handler.store(Some(handler));
    }
}

#[async_trait]
impl StreamHandler for PendingStreamHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        match self.handler.load_clone() {
            Some(handler) => handler.handle(stream).await,
            // Returning alone would tell the opener its upload was handled.
            None => stream.recv.refuse().await,
        }
    }
}

/// Builds a stream handler once the serving node is available.
pub trait MakeHandler: FnOnce(StreamContext) -> Arc<dyn StreamHandler> + Send + 'static {}
impl<F> MakeHandler for F where F: FnOnce(StreamContext) -> Arc<dyn StreamHandler> + Send + 'static {}

pub(crate) enum BuilderStreamProtocol {
    Ready(StreamRegistration),
    With {
        protocol: StreamProtocol,
        pending: Arc<PendingStreamHandler>,
        make: Box<dyn MakeHandler>,
    },
}

impl BuilderStreamProtocol {
    pub(crate) fn ready(protocol: StreamProtocol, handler: Arc<dyn StreamHandler>) -> Self {
        Self::Ready((protocol, handler))
    }

    pub(crate) fn with<F>(protocol: StreamProtocol, make: F) -> Self
    where
        F: MakeHandler,
    {
        Self::With {
            protocol,
            pending: Arc::new(PendingStreamHandler::new()),
            make: Box::new(make),
        }
    }
}

pub(crate) struct DeferredStreamProtocol {
    pending: Arc<PendingStreamHandler>,
    make: Box<dyn MakeHandler>,
}

impl DeferredStreamProtocol {
    pub(crate) fn build(self, context: StreamContext) -> BuiltStreamProtocol {
        BuiltStreamProtocol {
            pending: self.pending,
            handler: (self.make)(context),
        }
    }
}

pub(crate) struct BuiltStreamProtocol {
    pending: Arc<PendingStreamHandler>,
    handler: Arc<dyn StreamHandler>,
}

impl BuiltStreamProtocol {
    pub(crate) fn install(self) {
        self.pending.install(self.handler);
    }
}

pub(crate) fn split(
    registrations: Vec<BuilderStreamProtocol>,
) -> (Vec<StreamRegistration>, Vec<DeferredStreamProtocol>) {
    let mut ready = Vec::new();
    let mut deferred = Vec::new();
    for registration in registrations {
        match registration {
            BuilderStreamProtocol::Ready(registration) => ready.push(registration),
            BuilderStreamProtocol::With {
                protocol,
                pending,
                make,
            } => {
                ready.push((protocol, Arc::clone(&pending) as Arc<dyn StreamHandler>));
                deferred.push(DeferredStreamProtocol { pending, make });
            }
        }
    }
    (ready, deferred)
}
