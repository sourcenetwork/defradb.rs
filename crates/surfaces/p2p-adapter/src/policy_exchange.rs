//! Exchanging document policies with peers: each policy's revisions, the
//! signed version records of its collections and its relationship log go to
//! and come from every peer the node replicates a collection of the policy
//! with.
//!
//! **Which peers.** A node exchanges a policy with a connected peer that
//! - is a replicator target of one of the policy's collections (or of every
//!   collection),
//! - shares the pubsub topic of one of those collections (a subscriber, or
//!   the node it subscribed to),
//! - sent it a block of one of those collections, or
//! - asked it for the policy.
//!
//! **How.** One stream per exchange, both ways at once: the opener writes a
//! header (the policy, its log's heads) and then its bundle, everything the
//! peer's last known heads do not reach; the peer takes that in and answers
//! with its own bundle beyond the opener's heads. A node that does not use
//! the policy answers with an error and takes nothing.
//!
//! **When.** A driver on the network edge looks at every policy each
//! [`TICK`]: it exchanges with a peer whose last exchange did not see the
//! node's current heads, failed, or is older than [`REFRESH`]. What it takes
//! in releases the received blocks held back for it.
//!
//! **Refusals.** What the peer refused of the bundle it was sent comes back
//! with its answer, each record's CID and why; the opener logs a WARN when
//! the set changes and keeps it, with the last failure, for
//! [`PolicyExchanges::exchange_status`]. A peer that runs this protocol
//! without the field answers none.
//!
//! **Fetch.** [`PolicyExchanges::fetch_policy`] asks every connected peer for
//! a policy the node may not use or hold yet, with an empty bundle, and takes
//! in what each answers.
//!
//! The database work runs on its worker pool; only the streams run here.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use cid::Cid;
use defra_pinc::{InboundStream, PincTransport, Priority, StreamHandler, StreamProtocol};
use p2p::transport::PeerId;
use p2p::{DefraTopic, P2PTransport};
use rapidhash::fast::RandomState;
use regolith::sync::{HopscotchMap, OnceCell};
use serde::{Deserialize, Serialize};
use storage::corekv::Store;

use crate::pinc_peer::PincBlockstore;
pub use crate::policy_status::{PolicyExchangeStatus, PolicyExchanges, PolicyFetch, Refusal};

/// The stream protocol a policy is exchanged over.
pub const PROTOCOL: StreamProtocol = StreamProtocol {
    tag: b"/defra-acp/policy-exchange/1",
    priority: Priority::Sync,
    max_message: 64 * 1024,
    deadline: Duration::from_secs(120),
};

/// How often the driver looks for policies to exchange.
pub const TICK: Duration = Duration::from_millis(500);

/// How long after an exchange a peer is asked again though nothing changed
/// here: what the peer wrote reaches this node at the latest then.
pub const REFRESH: Duration = Duration::from_secs(10);

/// The largest bundle read from a stream.
const MAX_BUNDLE: usize = 64 * 1024 * 1024;

/// What opens a stream.
#[derive(Debug, Serialize, Deserialize)]
struct Header {
    policy_id: String,
    /// The opener's log heads: the peer answers with what they do not reach.
    heads: Vec<Cid>,
}

/// The answer to an exchange.
#[derive(Debug, Default, Serialize, Deserialize)]
struct Reply {
    #[serde(default)]
    bundle: Option<serde_bytes::ByteBuf>,
    #[serde(default)]
    error: Option<String>,
    /// What the peer refused of the opener's bundle: each record's or
    /// operation's CID and why.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    refused: Vec<(String, String)>,
}

fn refusals(rejected: &[(String, String)]) -> Vec<Refusal> {
    rejected
        .iter()
        .map(|(cid, reason)| Refusal {
            cid: cid.clone(),
            reason: reason.clone(),
        })
        .collect()
}

/// Why an exchange failed.
#[derive(Debug, thiserror::Error)]
pub enum ExchangeError {
    #[error("policy exchange with {peer}: {reason}")]
    Peer { peer: String, reason: String },
    #[error("policy exchange: {0}")]
    Local(String),
}

/// What the node last knew of one peer's copy of one policy.
#[derive(Clone, Debug, Default)]
struct PeerPolicy {
    /// The node's heads the peer last received.
    delivered: Option<Vec<Cid>>,
    /// The peer's heads as it last answered.
    learned: Vec<Cid>,
    /// When the last exchange ended, successful or not.
    at: Option<web_time::Instant>,
    failed: bool,
    /// Why the last exchange failed.
    error: Option<String>,
    /// What the peer refused of the last bundle it was sent.
    refused: Vec<(String, String)>,
}

type MergeHandler<S> = db::merge::merge_handler::DbMergeHandler<S, PincBlockstore<S>>;

/// The node's side of the exchange.
pub struct PolicyExchange<S>
where
    S: Store + 'static,
{
    db: Arc<db::DB<S>>,
    merge: Arc<MergeHandler<S>>,
    transport: PincTransport,
    /// Per `(peer, policy)`.
    peers: HopscotchMap<(String, String), PeerPolicy, RandomState>,
    /// Peers that asked for a policy, per policy.
    askers: HopscotchMap<(String, String), (), RandomState>,
}

impl<S> PolicyExchange<S>
where
    S: Store + 'static,
{
    pub fn new(db: Arc<db::DB<S>>, merge: Arc<MergeHandler<S>>, transport: PincTransport) -> Self {
        Self {
            db,
            merge,
            transport,
            peers: HopscotchMap::with_hasher(RandomState::default()),
            askers: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    /// Take `bundle` in on the database's pool and re-drive the blocks held
    /// back for what it stored; what it stored and refused.
    async fn take_in(
        &self,
        bundle: db::access::exchange::PolicyBundle,
    ) -> Result<db::access::exchange::ReceivedBundle, ExchangeError> {
        let merge = Arc::clone(&self.merge);
        let received = workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move { merge.take_in_policy_bundle(bundle).await },
        )
        .await
        .map_err(|e| ExchangeError::Local(e.to_string()))?
        .map_err(|e| ExchangeError::Local(e.to_string()))?;
        for (cid, reason) in &received.rejected {
            tracing::warn!(%cid, %reason, "policy exchange: a peer's record or operation is refused");
        }
        Ok(received)
    }

    /// The node's bundle of `policy_id` beyond `known`, encoded; `None`
    /// when it holds no revision of the policy.
    async fn bundle(
        &self,
        policy_id: &str,
        known: Vec<Cid>,
    ) -> Result<Option<(Vec<u8>, Vec<Cid>)>, ExchangeError> {
        let db = Arc::clone(&self.db);
        let policy_id = policy_id.to_owned();
        workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move {
                let Some(bundle) = db.policy_bundle(&policy_id, &known).await? else {
                    return Ok(None);
                };
                let heads = bundle.heads.clone();
                Ok::<_, db::Error>(Some((bundle.encode()?, heads)))
            },
        )
        .await
        .map_err(|e| ExchangeError::Local(e.to_string()))?
        .map_err(|e| ExchangeError::Local(e.to_string()))
    }

    async fn heads(&self, policy_id: &str) -> Result<Vec<Cid>, ExchangeError> {
        let db = Arc::clone(&self.db);
        let policy_id = policy_id.to_owned();
        workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move { db.policy_log_heads(&policy_id).await },
        )
        .await
        .map_err(|e| ExchangeError::Local(e.to_string()))?
        .map_err(|e| ExchangeError::Local(e.to_string()))
    }

    /// Exchange `policy_id` with `peer` once, both ways.
    pub async fn exchange(&self, peer: &PeerId, policy_id: &str) -> Result<(), ExchangeError> {
        let key = (peer.as_str().to_owned(), policy_id.to_owned());
        let state = self.peers.get(&key).unwrap_or_default();
        let outcome = self.exchange_once(peer, policy_id, &state).await;
        let mut next = state.clone();
        next.at = Some(web_time::Instant::now());
        match &outcome {
            Ok((delivered, learned, refused)) => {
                next.delivered = Some(delivered.clone());
                next.learned = learned.clone();
                next.failed = false;
                next.error = None;
                if *refused != state.refused {
                    for (cid, reason) in refused {
                        tracing::warn!(
                            peer = peer.as_str(),
                            policy = policy_id,
                            %cid,
                            %reason,
                            "policy exchange: the peer refused a record or operation this node sent"
                        );
                    }
                }
                next.refused = refused.clone();
            }
            Err(error) => {
                next.failed = true;
                let text = error.to_string();
                if state.error.as_deref() != Some(text.as_str()) {
                    tracing::warn!(%error, "policy exchange failed; it is tried again");
                }
                next.error = Some(text);
            }
        }
        self.peers.insert(key, next);
        outcome.map(|_| ())
    }

    async fn exchange_once(
        &self,
        peer: &PeerId,
        policy_id: &str,
        state: &PeerPolicy,
    ) -> Result<(Vec<Cid>, Vec<Cid>, Vec<(String, String)>), ExchangeError> {
        let failed = |reason: String| ExchangeError::Peer {
            peer: peer.as_str().to_owned(),
            reason,
        };
        let Some((bundle, heads)) = self.bundle(policy_id, state.learned.clone()).await? else {
            return Ok((Vec::new(), Vec::new(), Vec::new()));
        };
        let header = serde_ipld_dagcbor::to_vec(&Header {
            policy_id: policy_id.to_owned(),
            heads: heads.clone(),
        })
        .map_err(|e| ExchangeError::Local(e.to_string()))?;
        let (mut send, mut recv) = self
            .transport
            .open_stream(peer, Vec::new(), &PROTOCOL, header)
            .await
            .map_err(|e| failed(e.to_string()))?;
        send.write_vec(bundle)
            .await
            .map_err(|e| failed(e.to_string()))?;
        send.finish().await.map_err(|e| failed(e.to_string()))?;
        let answer = recv
            .read_to_end(MAX_BUNDLE)
            .await
            .map_err(|e| failed(e.to_string()))?;
        let reply: Reply =
            serde_ipld_dagcbor::from_slice(&answer).map_err(|e| failed(e.to_string()))?;
        if let Some(error) = reply.error {
            return Err(failed(error));
        }
        let Some(bundle) = reply.bundle else {
            return Ok((heads, Vec::new(), reply.refused));
        };
        let bundle = db::access::exchange::PolicyBundle::decode(&bundle)
            .map_err(|e| failed(e.to_string()))?;
        let learned = bundle.heads.clone();
        self.take_in(bundle).await?;
        Ok((heads, learned, reply.refused))
    }

    /// Ask `peer` for `policy_id` with an empty bundle, and take in what it
    /// answers.
    async fn fetch_from(&self, peer: &PeerId, policy_id: &str) -> PolicyFetch {
        let mut fetch = PolicyFetch {
            peer: peer.as_str().to_owned(),
            revisions: 0,
            versions: 0,
            operations: 0,
            refused: Vec::new(),
            error: None,
        };
        match self.fetch_once(peer, policy_id).await {
            Ok(Some(received)) => {
                fetch.revisions = received.revisions_stored.len();
                fetch.versions = received.versions_stored.len();
                fetch.operations = received.operations_stored.len();
                fetch.refused = refusals(&received.rejected);
            }
            Ok(None) => fetch.error = Some("the peer holds no revision of the policy".to_owned()),
            Err(error) => fetch.error = Some(error.to_string()),
        }
        fetch
    }

    async fn fetch_once(
        &self,
        peer: &PeerId,
        policy_id: &str,
    ) -> Result<Option<db::access::exchange::ReceivedBundle>, ExchangeError> {
        let failed = |reason: String| ExchangeError::Peer {
            peer: peer.as_str().to_owned(),
            reason,
        };
        let header = serde_ipld_dagcbor::to_vec(&Header {
            policy_id: policy_id.to_owned(),
            heads: Vec::new(),
        })
        .map_err(|e| ExchangeError::Local(e.to_string()))?;
        let (mut send, mut recv) = self
            .transport
            .open_stream(peer, Vec::new(), &PROTOCOL, header)
            .await
            .map_err(|e| failed(e.to_string()))?;
        send.finish().await.map_err(|e| failed(e.to_string()))?;
        let answer = recv
            .read_to_end(MAX_BUNDLE)
            .await
            .map_err(|e| failed(e.to_string()))?;
        let reply: Reply =
            serde_ipld_dagcbor::from_slice(&answer).map_err(|e| failed(e.to_string()))?;
        if let Some(error) = reply.error {
            return Err(failed(error));
        }
        let Some(bundle) = reply.bundle else {
            return Ok(None);
        };
        let bundle = db::access::exchange::PolicyBundle::decode(&bundle)
            .map_err(|e| failed(e.to_string()))?;
        if bundle.policy_id != policy_id {
            return Err(failed("the bundle names another policy".to_owned()));
        }
        self.take_in(bundle).await.map(Some)
    }

    /// Serve one exchange a peer opened.
    async fn serve(&self, stream: &mut InboundStream) -> Reply {
        let header: Header = match serde_ipld_dagcbor::from_slice(&stream.request.release()) {
            Ok(header) => header,
            Err(e) => return refusal(format!("the request does not decode: {e}")),
        };
        let body = match stream.recv.read_to_end(MAX_BUNDLE).await {
            Ok(body) => body,
            Err(e) => return refusal(format!("the bundle could not be read: {e}")),
        };
        if let Err(error) = self.db.check_exchanged_policy(&header.policy_id) {
            return refusal(error.to_string());
        }
        self.askers.insert(
            (stream.peer.as_str().to_owned(), header.policy_id.clone()),
            (),
        );
        let mut refused = Vec::new();
        if !body.is_empty() {
            match db::access::exchange::PolicyBundle::decode(&body) {
                Ok(bundle) if bundle.policy_id == header.policy_id => {
                    match self.take_in(bundle).await {
                        Ok(received) => refused = received.rejected,
                        Err(error) => return refusal(error.to_string()),
                    }
                }
                Ok(_) => return refusal("the bundle names another policy".to_owned()),
                Err(e) => return refusal(e.to_string()),
            }
        }
        match self.bundle(&header.policy_id, header.heads).await {
            Ok(bundle) => Reply {
                bundle: bundle.map(|(bytes, _)| serde_bytes::ByteBuf::from(bytes)),
                error: None,
                refused,
            },
            Err(error) => refusal(error.to_string()),
        }
    }

    /// The connected peers the node exchanges `policy_id` with.
    async fn peers_of(
        &self,
        policy_id: &str,
        connected: &[PeerId],
        replicators: &[p2p::replicator::ReplicatorInfo],
    ) -> Vec<PeerId> {
        let collections = self.db.policy_collection_ids(policy_id);
        let mut chosen: Vec<PeerId> = Vec::new();
        let mut take = |peer: &str| {
            if let Some(found) = connected.iter().find(|one| one.as_str() == peer) {
                if !chosen.contains(found) {
                    chosen.push(found.clone());
                }
            }
        };
        for replicator in replicators {
            if replicator.collections.is_empty()
                || replicator
                    .collections
                    .iter()
                    .any(|collection| collections.contains(collection))
            {
                take(&replicator.id);
            }
        }
        for collection in &collections {
            if let Ok(peers) = self
                .transport
                .topic_peers(DefraTopic::Collection(collection.clone()))
                .await
            {
                for peer in peers {
                    take(peer.as_str());
                }
            }
        }
        for peer in self.merge.access_senders(policy_id) {
            take(&peer);
        }
        for ((peer, policy), ()) in self.askers.iter() {
            if policy == policy_id {
                take(&peer);
            }
        }
        chosen
    }

    /// One pass of the driver: every policy with every peer it is due with.
    pub async fn pass(&self) {
        let policies = self.db.exchanged_policies();
        if policies.is_empty() {
            return;
        }
        let Ok(connected) = self.transport.connected_peers().await else {
            return;
        };
        if connected.is_empty() {
            return;
        }
        let replicators = self.transport.list_replicators().await.unwrap_or_default();
        for policy in policies {
            let Ok(heads) = self.heads(&policy).await else {
                continue;
            };
            for peer in self.peers_of(&policy, &connected, &replicators).await {
                let key = (peer.as_str().to_owned(), policy.clone());
                let state = self.peers.get(&key).unwrap_or_default();
                let due = state.failed
                    || state.delivered.as_ref() != Some(&heads)
                    || state.at.is_none_or(|at| at.elapsed() >= REFRESH);
                if !due {
                    continue;
                }
                let _ = self.exchange(&peer, &policy).await;
            }
        }
    }
}

fn refusal(reason: String) -> Reply {
    Reply {
        bundle: None,
        error: Some(reason),
        refused: Vec::new(),
    }
}

#[async_trait]
impl<S> PolicyExchanges for PolicyExchange<S>
where
    S: Store + 'static,
{
    async fn fetch_policy(&self, policy_id: &str) -> Vec<PolicyFetch> {
        let Ok(connected) = self.transport.connected_peers().await else {
            return Vec::new();
        };
        let mut fetched = Vec::new();
        for peer in connected {
            fetched.push(self.fetch_from(&peer, policy_id).await);
        }
        fetched
    }

    async fn unreplicable(&self, collections: &[String]) -> Vec<String> {
        let db = Arc::clone(&self.db);
        let collections = collections.to_vec();
        let found = workers::run_on(
            self.db.pool(),
            workers::Target::LeastLoaded,
            move || async move { db.unreplicable(&collections).await },
        )
        .await;
        match found {
            Ok(Ok(reasons)) => reasons,
            Ok(Err(error)) => {
                tracing::debug!(%error, "could not check what a replicator can carry");
                Vec::new()
            }
            Err(error) => {
                tracing::debug!(%error, "could not check what a replicator can carry");
                Vec::new()
            }
        }
    }

    fn exchange_status(&self) -> Vec<PolicyExchangeStatus> {
        let mut status: Vec<PolicyExchangeStatus> = self
            .peers
            .iter()
            .map(|((peer, policy_id), state)| PolicyExchangeStatus {
                peer,
                policy_id,
                seconds_ago: state.at.map(|at| at.elapsed().as_secs()),
                error: state.error.clone(),
                refused: refusals(&state.refused),
            })
            .collect();
        status.sort_by(|a, b| (&a.policy_id, &a.peer).cmp(&(&b.policy_id, &b.peer)));
        status
    }
}

/// Serves [`PROTOCOL`] once the node's exchange is set.
pub struct ExchangeHandler<S>
where
    S: Store + 'static,
{
    exchange: Arc<OnceCell<Arc<PolicyExchange<S>>>>,
}

impl<S> ExchangeHandler<S>
where
    S: Store + 'static,
{
    pub fn new(exchange: Arc<OnceCell<Arc<PolicyExchange<S>>>>) -> Self {
        Self { exchange }
    }
}

#[async_trait]
impl<S> StreamHandler for ExchangeHandler<S>
where
    S: Store + 'static,
{
    async fn handle(&self, stream: &mut InboundStream) {
        let reply = match self.exchange.get() {
            Some(exchange) => exchange.serve(stream).await,
            None => refusal("the node is starting".to_owned()),
        };
        let Ok(bytes) = serde_ipld_dagcbor::to_vec(&reply) else {
            return;
        };
        if stream.send.write_vec(bytes).await.is_ok() {
            let _ = stream.send.finish().await;
        }
    }
}

/// Run the driver every [`TICK`] until `shutdown`.
pub async fn drive<S>(exchange: Arc<PolicyExchange<S>>, shutdown: p2p::sync::SyncShutdownHandle)
where
    S: Store + 'static,
{
    while !shutdown.is_shutting_down() {
        exchange.pass().await;
        p2p::rt::time::sleep(TICK).await;
    }
}
