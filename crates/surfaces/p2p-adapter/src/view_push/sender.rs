//! The sender: each version a completed build wrote is broadcast on
//! the view's topic and pushed directly to every replicator whose
//! collections include the view (`defra.view.sync.push`, `.topic`,
//! `.replicator`), signed. A version whose items pass the inline budget, or
//! whose broadcast passes one topic message, goes with its header alone
//! (`defra.view.sync.push.large_version`). A receiver's refusal is final and
//! counted (`defra.view.sync.push.refusal`).

use std::sync::Arc;

use defra_pinc::{verify_signed, MessageSigner, PincSyncCoordinator, PincTransport};
use p2p::message::{
    decode_signed, encode_signed, view_topic, ViewPush, ViewPushReply, ViewRef,
    VIEW_PUSH_INLINE_BUDGET,
};
use p2p::rt::mpsc;
use p2p::transport::PeerId;
use p2p::{DefraTopic, P2PTransport};
use views::sync::{PushedBlocks, WrittenVersion};

use super::budget::{queued_size, QueueBudget, QUEUE_BYTES};
use super::receiver::{receive_broadcast, ViewPushReceiver};
use super::refusals::{refusal_reason, RefusedPush, ViewPushRefusals};
use super::{view_push_protocol, MAX_VIEW_PUSH_REPLY, VIEW_PUSH_DEADLINE};
use crate::{P2PError, P2PResult};

/// How many completed builds may wait for the sender, whatever their size;
/// what bounds the queue is its byte budget ([`QUEUE_BYTES`]). A build past
/// either is not pushed, and the group's next version carries its output.
const QUEUE_BUILDS: usize = 4096;

/// Sends this node's view versions, and judges the broadcasts it receives.
pub struct ViewPusher {
    db: Arc<db::DB>,
    transport: PincTransport,
    coordinator: Arc<PincSyncCoordinator>,
    signer: MessageSigner,
    receiver: ViewPushReceiver,
    refusals: ViewPushRefusals,
    queue: mpsc::Sender<(db::WrittenVersions, usize)>,
    queued: QueueBudget,
}

impl ViewPusher {
    /// A sender of `db`'s view versions over `transport`, to the replicators
    /// `coordinator` holds, and the service on `edge` that sends them. It is
    /// set as `db`'s view version sender.
    pub fn start(
        db: Arc<db::DB>,
        transport: PincTransport,
        coordinator: Arc<PincSyncCoordinator>,
        intake: super::IntakeCell,
        edge: &edge::Edge,
    ) -> (Arc<Self>, edge::Service) {
        let (queue, mut written) = mpsc::channel(QUEUE_BUILDS);
        let pusher = Arc::new(Self {
            receiver: ViewPushReceiver::new(Arc::clone(&db), intake),
            signer: transport.message_signer(),
            db: Arc::clone(&db),
            transport,
            coordinator,
            refusals: ViewPushRefusals::default(),
            queue,
            queued: QueueBudget::new(QUEUE_BYTES),
        });
        let sending = Arc::downgrade(&pusher);
        let service = edge.spawn_service(async move {
            while let Some((versions, size)) = written.recv().await {
                let Some(pusher) = sending.upgrade() else {
                    return;
                };
                pusher.send(versions).await;
                pusher.queued.release(size);
            }
        });
        db.set_view_version_sender(Arc::new(Queue(Arc::downgrade(&pusher))));
        (pusher, service)
    }

    /// Every refusal this node's pushes got.
    pub fn refusals(&self) -> Vec<RefusedPush> {
        self.refusals.snapshot()
    }

    /// The bytes of completed builds' versions that wait for the sender or
    /// are being pushed now: 0 once every build's pushes are answered.
    pub fn pending_bytes(&self) -> usize {
        self.queued.used()
    }

    /// Subscribes to the topics of the views among `collection_ids`
    /// (`defra.view.sync.push.topic`). A topic that cannot be joined keeps
    /// none of the others from being joined; the first failure is returned.
    pub async fn subscribe_views(&self, collection_ids: &[String]) -> P2PResult<()> {
        let mut result = Ok(());
        for collection_id in collection_ids {
            if self.is_view(collection_id)? {
                let joined = self
                    .transport
                    .subscribe_raw(view_topic(collection_id))
                    .await;
                result = result.and(joined.map(drop).map_err(|error| {
                    P2PError::transport(format!("view {collection_id}'s topic: {error}"))
                }));
            }
        }
        result
    }

    /// Unsubscribes from the topics of the views among `collection_ids`, each
    /// whatever became of the others; the first failure is returned.
    pub async fn unsubscribe_views(&self, collection_ids: &[String]) -> P2PResult<()> {
        let mut result = Ok(());
        for collection_id in collection_ids {
            if self.is_view(collection_id)? {
                let left = self
                    .transport
                    .unsubscribe(DefraTopic::Custom(view_topic(collection_id)))
                    .await;
                result = result.and(left.map(drop).map_err(|error| {
                    P2PError::transport(format!("view {collection_id}'s topic: {error}"))
                }));
            }
        }
        result
    }

    /// Whether `topic` is a view's topic.
    pub fn is_view_topic(topic: &str) -> bool {
        topic.starts_with("view/v1/")
    }

    /// Has the staged versions' fetches ask at once, as a peer connected.
    pub fn peer_connected(&self) {
        self.receiver.peer_connected();
    }

    /// Judges a broadcast `source` published on a view's topic.
    pub async fn receive_broadcast(&self, source: &PeerId, data: &[u8]) {
        receive_broadcast(&self.receiver, source, data).await;
    }

    fn is_view(&self, collection_id: &str) -> P2PResult<bool> {
        Ok(self
            .db
            .find_collection_by_id(collection_id)?
            .is_some_and(|collection| collection.schema().query.is_some()))
    }

    /// Broadcasts and pushes `written`'s versions, one at a time, until one of
    /// them may not be sent any more: whether the view syncs is read before
    /// each message, so a policy that commits meanwhile lets at most the one
    /// on its way go out (`proofs/tla/ViewSendCheck.tla`).
    async fn send(&self, written: db::WrittenVersions) {
        let replicators = match self.replicators(&written.collection_id).await {
            Ok(replicators) => replicators,
            Err(error) => {
                tracing::warn!(view = %written.name, %error, "could not list the replicators of a view");
                Vec::new()
            }
        };
        for version in written.versions.iter() {
            if replicators.is_empty() && self.reaches_nobody().await {
                continue;
            }
            let blocks = match self.blocks(version.clone()).await {
                Ok(Some(blocks)) => blocks,
                Ok(None) => {
                    tracing::debug!(view = %written.name, header = %version.header, "a view version is no longer stored; it is not pushed");
                    continue;
                }
                Err(error) => {
                    tracing::warn!(view = %written.name, header = %version.header, %error, "a view version could not be read; it is not pushed");
                    continue;
                }
            };
            if !self.may_send(&written).await {
                return;
            }
            let push = ViewPush::of_version(
                ViewRef {
                    collection: written.collection_id.clone(),
                    definition: written.definition,
                },
                blocks.header,
                blocks.items,
                VIEW_PUSH_INLINE_BUDGET,
            );
            if let Err(error) = self.broadcast(&written.collection_id, &push).await {
                tracing::debug!(view = %written.name, %error, "a view broadcast was not published");
            }
            for peer in &replicators {
                if !self.may_send(&written).await {
                    return;
                }
                match Box::pin(self.push_to(peer, &push)).await {
                    Ok(None) => {}
                    Ok(Some(reason)) => {
                        tracing::debug!(view = %written.name, %peer, reason, "a view push was refused");
                        self.refusals.record(
                            &written.name,
                            &written.collection_id,
                            peer.as_str(),
                            &reason,
                        );
                    }
                    Err(error) => {
                        tracing::debug!(view = %written.name, %peer, %error, "a view push failed");
                    }
                }
            }
        }
    }

    /// Whether a broadcast would be sent to nobody, so a version needs no
    /// reading or signing for it. Asked for each version: a peer may connect
    /// while a build's versions go out.
    async fn reaches_nobody(&self) -> bool {
        matches!(self.transport.publish_reaches().await, Ok(false))
    }

    /// The blocks of `version`, read on a database worker as it is sent, so
    /// the queue holds none.
    async fn blocks(&self, version: WrittenVersion) -> P2PResult<Option<PushedBlocks>> {
        let db = Arc::clone(&self.db);
        let pool = db.pool().cloned();
        Ok(workers::run_on(
            pool.as_ref(),
            workers::Target::LeastLoaded,
            move || async move {
                db.view_version_blocks(&version, VIEW_PUSH_INLINE_BUDGET)
                    .await
            },
        )
        .await??)
    }

    /// Whether `written`'s versions may be sent now; not when that cannot be
    /// read.
    async fn may_send(&self, written: &db::WrittenVersions) -> bool {
        match self
            .eligible(&written.collection_id, written.definition.to_string())
            .await
        {
            Ok(eligible) => eligible,
            Err(error) => {
                tracing::warn!(view = %written.name, %error, "could not read whether a view syncs; its versions are not pushed");
                false
            }
        }
    }

    /// Whether the view `collection_id` is eligible for sync here now, in
    /// the generation of `definition` too, read on a database worker.
    async fn eligible(&self, collection_id: &str, definition: String) -> P2PResult<bool> {
        let db = Arc::clone(&self.db);
        let collection_id = collection_id.to_owned();
        let pool = db.pool().cloned();
        Ok(workers::run_on(
            pool.as_ref(),
            workers::Target::LeastLoaded,
            move || async move { db.view_versions_send(&collection_id, &definition).await },
        )
        .await??)
    }

    /// The replicators whose collections include the view `collection_id`.
    async fn replicators(&self, collection_id: &str) -> P2PResult<Vec<PeerId>> {
        let replicators = self
            .coordinator
            .list_replicators()
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        Ok(replicators
            .into_iter()
            .filter(|replicator| {
                replicator
                    .collections
                    .iter()
                    .any(|collection| collection == collection_id)
            })
            .filter_map(|replicator| defra_pinc::parse_canonical_peer_id(&replicator.id).ok())
            .collect())
    }

    async fn broadcast(&self, collection_id: &str, push: &ViewPush) -> P2PResult<()> {
        let mut bytes = self.signed(push.clone())?;
        if bytes.len() > self.transport.max_raw_publish().unwrap_or(usize::MAX) {
            bytes = self.signed(push.header_only())?;
        }
        self.transport
            .publish_raw(view_topic(collection_id), bytes)
            .await
            .map_err(|error| P2PError::transport(error.to_string()))?;
        Ok(())
    }

    /// Pushes `push` to `peer`: `None` when it took the version, or the
    /// reason it refused it.
    async fn push_to(&self, peer: &PeerId, push: &ViewPush) -> P2PResult<Option<String>> {
        let request = self.signed(push.clone())?;
        let exchange = async {
            let (mut send, mut recv) = self
                .transport
                .open_stream(peer, Vec::new(), &view_push_protocol(), request)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
            send.finish()
                .await
                .map_err(|error| P2PError::transport(error.to_string()))?;
            recv.read_to_end(MAX_VIEW_PUSH_REPLY)
                .await
                .map_err(|error| P2PError::transport(error.to_string()))
        };
        let bytes = p2p::rt::time::timeout(VIEW_PUSH_DEADLINE, exchange)
            .await
            .map_err(|_| P2PError::transport("a view push had no reply in time"))??;
        let mut reply: ViewPushReply =
            decode_signed(&bytes).map_err(|error| P2PError::transport(error.to_string()))?;
        verify_signed(peer, &mut reply).map_err(|error| P2PError::transport(error.to_string()))?;
        Ok(reply.refusal.map(|reason| refusal_reason(peer, &reason)))
    }

    fn signed(&self, mut push: ViewPush) -> P2PResult<Vec<u8>> {
        self.signer
            .sign(&mut push)
            .map_err(|error| P2PError::transport(error.to_string()))?;
        encode_signed(&push).map_err(|error| P2PError::transport(error.to_string()))
    }
}

/// The database's handle on the sender: queues a completed build's versions
/// for the sending service, without waiting.
struct Queue(std::sync::Weak<ViewPusher>);

impl db::ViewVersionSender for Queue {
    fn versions_written(&self, written: db::WrittenVersions) {
        let Some(pusher) = self.0.upgrade() else {
            return;
        };
        let size = queued_size(&written);
        if !pusher.queued.try_reserve(size) {
            tracing::warn!(
                view = %written.name,
                bytes = size,
                "the view push queue is full; a build's versions are not pushed"
            );
            return;
        }
        if pusher.queue.try_send((written, size)).is_err() {
            pusher.queued.release(size);
            tracing::warn!("the view push queue is full; a build's versions are not pushed");
        }
    }
}
