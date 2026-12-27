//! Embedder stream protocols (`defra.stream_protocols`): pinc nodes that
//! serve test protocols, and the actions that open them. Such a node can also
//! embed a merge validator (`crate::merge_validator::RejectValue`).
//!
//! Stream protocols and merge validators are a Rust embedder API with no
//! HTTP, CLI or Go surface, so every action here runs under the in-process
//! client only. Under any other client they stop with `unsupported op`, which
//! the testo report counts as unsupported rather than failed.

mod admit;
mod new_stream_node;
mod open;
mod read_kept;
mod unblock;

pub use admit::{AllowStreamPeer, DenyStreamPeer};
pub use new_stream_node::NewStreamNode;
pub use open::{OpenStream, ReadMode};
pub use read_kept::ReadKeptStream;
pub use unblock::UnblockStreamHandlers;

use std::net::{IpAddr, Ipv4Addr};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use defra_node::{AccessHooks, Node, NodeBuilder, PincConfig, StreamContext};
use defra_pinc::{
    InboundStream, Priority, ProtocolRecvStream, ProtocolSendStream, StreamHandler, StreamProtocol,
};
use rapidhash::fast::RandomState;
use regolith::sync::{Atom, HopscotchMap, SegQueue};
use serde::{Deserialize, Serialize};

use crate::merge_validator::RejectValue;
use crate::scenario::Failure;
use crate::test_case::State;

/// What a stuck or holding handler writes once it is serving, so an opener
/// knows its stream reached a handler.
pub const STARTED: &[u8] = b"started";

/// What a blocking handler writes after `started` once it is released, and
/// what it writes when its escape passes first.
pub const RELEASED: &[u8] = b"released";
pub const NEVER_RELEASED: &[u8] = b"never released";

/// How long a blocking handler blocks before it gives up waiting to be
/// released: under its protocol's 30 s deadline and over a kept stream's 10 s
/// read timeout, so a release that never came reads as `never released`, and a
/// stream reset only once the handler yields reads as still open.
const BLOCKING_ESCAPE: Duration = Duration::from_secs(15);

static HANDLERS_RELEASED: AtomicBool = AtomicBool::new(false);

fn block_handlers() {
    HANDLERS_RELEASED.store(false, Ordering::Release);
}

pub(super) fn unblock_handlers() {
    HANDLERS_RELEASED.store(true, Ordering::Release);
}

/// How a test protocol's handler behaves.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Handler {
    /// Replies `{"peer": <opener>, "request": <request>}` and finishes.
    #[default]
    Echo,
    /// Runs the request as a GraphQL query on its node, through the node's
    /// request path, and replies with the result's data.
    Query,
    /// Releases its request, writes `started` and never returns.
    Stuck,
    /// Keeps its request, writes `started` and never returns.
    Hold,
    /// Releases its request, writes `started`, then writes 16 MiB in one
    /// write, far past any stream window, and never returns.
    Flood,
    /// Releases its request, writes `started`, then blocks its thread
    /// synchronously until `UnblockStreamHandlers` runs, writes `released`
    /// and finishes. Fifteen seconds without a release, it writes `never
    /// released` instead.
    Blocking,
    /// Releases its request, writes `started`, finishes and returns without
    /// reading past its request.
    Returns,
    /// Releases its request and waits forever without answering.
    Silent,
    /// Releases its request and resets the stream with an application code.
    Reject,
    /// Releases its request, writes more than one receive-gather chunk and
    /// finishes.
    Chunks,
    /// Releases its request, writes four bytes and finishes before eight.
    Short,
    /// Runs its request on the context's node and replies with the query data
    /// and the serving node's peer ID as the context and the stream name it.
    Local,
}

/// A request limit: bytes, or a peer's share of the priority's budget.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Size {
    Bytes(usize),
    /// One peer's whole share of the protocol's priority.
    Share,
    /// One byte more than that.
    AboveShare,
}

impl Default for Size {
    fn default() -> Self {
        Self::Bytes(1024)
    }
}

/// A test protocol, as a scenario names it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtocolSpec {
    pub tag: String,
    /// `control`, `replication`, `sync` (the default) or `bulk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default)]
    pub max_message: Size,
    /// The handler's deadline; 30 s when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub deadline_millis: Option<u64>,
    /// The most streams one peer may open for this protocol; the default when unset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_streams_per_peer: Option<usize>,
    #[serde(default)]
    pub handler: Handler,
}

impl ProtocolSpec {
    fn priority(&self) -> crate::Result<Priority> {
        match self.priority.as_deref().unwrap_or("sync") {
            "control" => Ok(Priority::Control),
            "replication" => Ok(Priority::Replication),
            "sync" => Ok(Priority::Sync),
            "bulk" => Ok(Priority::Bulk),
            other => Err(Failure::operation(format!("no priority {other}"))),
        }
    }

    /// The protocol this spec names.
    pub fn protocol(&self) -> crate::Result<StreamProtocol> {
        let priority = self.priority()?;
        let share = defra_pinc::peer_share_bytes(priority);
        let max_message = match self.max_message {
            Size::Bytes(bytes) => bytes,
            Size::Share => share,
            Size::AboveShare => share + 1,
        };
        // ponytail: a test protocol's tag lives for the test process.
        let tag = Box::leak(self.tag.clone().into_bytes().into_boxed_slice());
        let protocol = StreamProtocol::new(
            tag,
            priority,
            max_message,
            Duration::from_millis(self.deadline_millis.unwrap_or(30_000)),
        );
        Ok(match self.max_streams_per_peer {
            Some(max) => protocol.with_max_streams_per_peer(max),
            None => protocol,
        })
    }
}

/// How a stream node of a test starts.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamNodeSpec {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub protocols: Vec<ProtocolSpec>,
    /// Admit only peers allowed with `AllowStreamPeer`.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit_allowlist: bool,
    /// Build the node with no P2P at all, still registering the protocols.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub without_network: bool,
    /// Collections this node's merge validator claims by name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub claimed_collections: Vec<String>,
    /// Embed this merge validator.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub merge_validator: Option<RejectValue>,
}

/// Keep the Local fixture's weak context so Close can observe shutdown.
pub fn build(spec: &StreamNodeSpec) -> crate::Result<(Arc<Node>, Option<StreamContext>)> {
    if spec
        .protocols
        .iter()
        .any(|protocol| protocol.handler == Handler::Blocking)
    {
        block_handlers();
    }
    let mut builder = NodeBuilder::default();
    if !spec.without_network {
        builder = builder.with_pinc(PincConfig {
            bind: std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            allowlist: match spec.explicit_allowlist {
                true => defra_pinc::PincAllowlistConfig::Explicit(Default::default()),
                false => defra_pinc::PincAllowlistConfig::AcceptAll,
            },
            ..Default::default()
        });
    }
    let local = Arc::new(Atom::new(None));
    if !spec.claimed_collections.is_empty() || spec.merge_validator.is_some() {
        let mut hooks = AccessHooks::new(spec.claimed_collections.clone());
        if let Some(validator) = &spec.merge_validator {
            hooks = hooks.with_merge_validator(Arc::new(validator.clone()));
        }
        builder = builder.with_access_hooks(hooks);
    }
    for protocol in &spec.protocols {
        let built = protocol.protocol()?;
        let behaviour = protocol.handler;
        let local = Arc::clone(&local);
        builder = builder.with_stream_protocol_with(built, move |context| {
            if behaviour == Handler::Local {
                local.store(Some(context.clone()));
            }
            Arc::new(TestHandler { behaviour, context })
        });
    }
    let node = workers::block_on(builder.build())
        .map_err(|error| Failure::operation(error.to_string()))?
        .map_err(|error| Failure::operation(error.to_string()))?;
    Ok((Arc::new(node), local.load_clone()))
}

struct TestHandler {
    behaviour: Handler,
    context: StreamContext,
}

#[async_trait]
impl StreamHandler for TestHandler {
    async fn handle(&self, stream: &mut InboundStream) {
        match self.behaviour {
            Handler::Echo => {
                let request = stream.request.release();
                let reply = serde_json::json!({
                    "peer": stream.peer.to_string(),
                    "request": String::from_utf8_lossy(&request),
                })
                .to_string();
                if stream.send.write_all(reply.as_bytes()).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Query => {
                let Some(node) = self.context.node() else {
                    return;
                };
                let query = String::from_utf8_lossy(&stream.request.release()).into_owned();
                let response = node.execute(&query).await;
                let reply = serde_json::to_vec(&response.data).unwrap_or_default();
                if stream.send.write_all(&reply).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Stuck => {
                stream.request.release();
                let _ = stream.send.write_all(STARTED).await;
                std::future::pending::<()>().await;
            }
            Handler::Hold => {
                let _ = stream.send.write_all(STARTED).await;
                std::future::pending::<()>().await;
            }
            Handler::Flood => {
                stream.request.release();
                let _ = stream.send.write_all(STARTED).await;
                let _ = stream.send.write_all(&vec![0u8; 16 << 20]).await;
                std::future::pending::<()>().await;
            }
            Handler::Blocking => {
                stream.request.release();
                if stream.send.write_all(STARTED).await.is_err() {
                    return;
                }
                let escape = std::time::Instant::now() + BLOCKING_ESCAPE;
                let mut released = HANDLERS_RELEASED.load(Ordering::Acquire);
                while !released && std::time::Instant::now() < escape {
                    std::thread::sleep(Duration::from_millis(1));
                    released = HANDLERS_RELEASED.load(Ordering::Acquire);
                }
                let outcome = if released { RELEASED } else { NEVER_RELEASED };
                if stream.send.write_all(outcome).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Returns => {
                stream.request.release();
                if stream.send.write_all(STARTED).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Silent => {
                stream.request.release();
                std::future::pending::<()>().await;
            }
            Handler::Reject => {
                stream.request.release();
                let _ = stream.send.reset(defra_pinc::APP_CODE_MIN + 1).await;
            }
            Handler::Chunks => {
                stream.request.release();
                let bytes = vec![b'a'; 64 * 1024 + 1];
                if stream.send.write_all(&bytes).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Short => {
                stream.request.release();
                if stream.send.write_all(b"abcd").await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
            Handler::Local => {
                let query = String::from_utf8_lossy(&stream.request.release()).into_owned();
                let reply = match self.context.node() {
                    Some(node) => {
                        let response = node.execute(&query).await;
                        serde_json::json!({
                            "context": self.context.local_peer_id().as_str(),
                            "stream": stream.local.as_str(),
                            "data": response.data,
                        })
                    }
                    None => serde_json::json!({ "node": "gone" }),
                };
                let reply = serde_json::to_vec(&reply).unwrap_or_default();
                if stream.send.write_all(&reply).await.is_ok() {
                    let _ = stream.send.finish().await;
                }
            }
        }
    }
}

/// A stream an opener keeps open across actions.
pub struct KeptStream {
    pub send: ProtocolSendStream,
    pub recv: ProtocolRecvStream,
}

/// The streams a test keeps open, by name. Each name holds a one-slot queue,
/// so a stream is taken out by value: the map's removed entries may outlive
/// the removal, an owned stream may not.
#[derive(Clone)]
pub struct KeptStreams(Arc<HopscotchMap<String, Arc<SegQueue<KeptStream>>, RandomState>>);

impl Default for KeptStreams {
    fn default() -> Self {
        Self(Arc::new(HopscotchMap::with_hasher(RandomState::default())))
    }
}

impl KeptStreams {
    pub fn keep(&self, name: &str, stream: KeptStream) {
        let slot = Arc::new(SegQueue::new());
        slot.push(stream);
        self.0.insert(name.to_owned(), slot);
    }

    /// Take stream `name` out, to read it to its end.
    pub fn take(&self, name: &str) -> crate::Result<KeptStream> {
        self.0
            .get(name)
            .and_then(|slot| slot.pop())
            .ok_or_else(|| Failure::operation(format!("no kept stream {name}")))
    }
}

/// The in-process node `name` runs, or `unsupported` under another client.
pub fn in_process(state: &State, name: &str, op: &str) -> crate::Result<Arc<Node>> {
    state.node(name)?.node.clone().ok_or_else(|| {
        Failure::unsupported(format!(
            "{op}: stream protocols are an embedder API with no HTTP, CLI or Go surface"
        ))
    })
}

/// Node `node`'s pinc peer ID.
pub fn peer_id(state: &State, node: &Node) -> crate::Result<String> {
    let system = node
        .p2p_system()
        .ok_or_else(|| Failure::operation("the node has no P2P".into()))?;
    state
        .block_on(system.ops().local_peer_id())
        .map_err(|e| Failure::operation(e.to_string()))
}

/// An address node `node` can be dialled at, once pinc has one.
pub fn address(state: &State, node: &Node) -> crate::Result<String> {
    let system = node
        .p2p_system()
        .ok_or_else(|| Failure::operation("the node has no P2P".into()))?;
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let addresses = state
            .block_on(system.ops().listen_addresses())
            .map_err(|e| Failure::operation(e.to_string()))?;
        if let Some(address) = addresses.into_iter().find(|a| a.contains("@127.0.0.1:")) {
            return Ok(address);
        }
        if std::time::Instant::now() >= deadline {
            return Err(Failure::operation("no dialable pinc address".into()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
