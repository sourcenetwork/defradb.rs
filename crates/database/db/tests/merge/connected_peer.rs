//! A transport whose one remote peer is connected: what it answers a PushLog
//! and a gossip publish with is up to the test.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use p2p::message::PushLogReply;
use p2p::transport::PeerId;

/// Overrides the reply to the request with this 0-based arrival index; `None`
/// leaves the configured reply.
pub(super) type ReplyScript = Arc<
    dyn Fn(usize) -> futures::future::BoxFuture<'static, Option<p2p::Result<PushLogReply>>>
        + Send
        + Sync,
>;

/// What a gossip publish to [`ConnectedPeerTransport`] does. The remote peer
/// is connected but never subscribed, so the default finds no peer on either
/// topic.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum PublishFails {
    /// No peer subscribed to either topic: gossipsub's `InsufficientPeers`.
    #[default]
    BothTopics,
    /// Only the collection topic has no peer.
    CollectionTopic,
    /// Only the document topic has no peer.
    DocumentTopic,
    /// The transport is gone, which is not a no-subscriber case.
    Transport,
}

#[derive(Clone)]
pub(super) struct ConnectedPeerTransport {
    local: PeerId,
    remote: PeerId,
    replies: Option<(bool, regolith::sync::BoundedSender<p2p::PushLogRequest>)>,
    remove_on_reply: Option<Arc<storage::stores::Peerstore>>,
    require_selected_authority: Option<Arc<storage::stores::Peerstore>>,
    before_reply: Option<Arc<dyn BeforeReplyCallback + Send + Sync>>,
    retry_after_ms: Option<u64>,
    replicators: Option<Vec<p2p::ReplicatorInfo>>,
    script: Option<ReplyScript>,
    arrivals: Arc<kovan::Atom<Vec<Instant>>>,
    publishes: Arc<AtomicUsize>,
    publish_fails: PublishFails,
    /// Pushes of this document are recorded, then fail as a closed connection.
    failing_doc: Option<String>,
}

impl ConnectedPeerTransport {
    pub(super) fn new(local: &str, remote: &str) -> Self {
        Self {
            local: PeerId::new(local.to_string()),
            remote: PeerId::new(remote.to_string()),
            replies: None,
            remove_on_reply: None,
            require_selected_authority: None,
            before_reply: None,
            retry_after_ms: None,
            replicators: None,
            script: None,
            arrivals: Arc::new(kovan::Atom::new(Vec::new())),
            publishes: Arc::new(AtomicUsize::new(0)),
            publish_fails: PublishFails::BothTopics,
            failing_doc: None,
        }
    }

    pub(super) fn failing_pushes_of(mut self, doc_id: &str) -> Self {
        self.failing_doc = Some(doc_id.to_string());
        self
    }

    /// What this transport's gossip publishes do.
    pub(super) fn with_publish_fails(mut self, publish_fails: PublishFails) -> Self {
        self.publish_fails = publish_fails;
        self
    }

    pub(super) fn listing_replicators(mut self, replicators: Vec<p2p::ReplicatorInfo>) -> Self {
        self.replicators = Some(replicators);
        self
    }

    /// How many gossip publishes reached this transport. The remote peer is
    /// connected but never subscribed, so each one finds no subscriber.
    pub(super) fn publishes(&self) -> usize {
        self.publishes.load(Ordering::SeqCst)
    }

    pub(super) fn with_reply_script(mut self, script: ReplyScript) -> Self {
        self.script = Some(script);
        self
    }

    /// When each PushLog reached this transport, in arrival order.
    pub(super) fn arrivals(&self) -> Vec<Instant> {
        self.arrivals.load_clone()
    }

    pub(super) fn with_replies(
        mut self,
        acknowledged: bool,
        requests: regolith::sync::BoundedSender<p2p::PushLogRequest>,
    ) -> Self {
        self.replies = Some((acknowledged, requests));
        self
    }

    pub(super) fn removing_subscription_on_reply(
        mut self,
        store: Arc<storage::stores::Peerstore>,
    ) -> Self {
        self.remove_on_reply = Some(store);
        self
    }

    pub(super) fn requiring_selected_authority(
        mut self,
        store: Arc<storage::stores::Peerstore>,
    ) -> Self {
        self.require_selected_authority = Some(store);
        self
    }

    pub(super) fn with_reply_hook(
        mut self,
        hook: Arc<dyn BeforeReplyCallback + Send + Sync>,
    ) -> Self {
        self.before_reply = Some(hook);
        self
    }

    pub(super) fn with_retry_after(mut self, millis: u64) -> Self {
        self.retry_after_ms = Some(millis);
        self
    }
}

fn unreachable_transport() -> p2p::Error {
    p2p::Error::Transport("not reached before the replicator guard in this test".to_string())
}

#[async_trait::async_trait]
impl p2p::P2PTransport for ConnectedPeerTransport {
    type ResponseToken = ();

    fn local_peer_id(&self) -> &PeerId {
        &self.local
    }

    fn local_public_key_proto(&self) -> &[u8] {
        &[]
    }

    fn sign(&self, _data: &[u8]) -> p2p::Result<Vec<u8>> {
        Ok(Vec::new())
    }

    async fn dial(
        &self,
        _peer_id: &PeerId,
        _addrs: Vec<p2p::transport::PeerAddr>,
    ) -> p2p::Result<()> {
        Ok(())
    }

    async fn disconnect(&self, _peer_id: &PeerId) -> p2p::Result<()> {
        Ok(())
    }

    async fn connected_peers(&self) -> p2p::Result<Vec<PeerId>> {
        Ok(vec![self.remote.clone()])
    }

    async fn listen_addresses(&self) -> p2p::Result<Vec<p2p::transport::PeerAddr>> {
        Ok(Vec::new())
    }

    async fn poll_until_connected(&self, _peer_id: &PeerId, _timeout: Duration) -> p2p::Result<()> {
        Ok(())
    }

    async fn peer_addresses(&self) -> p2p::Result<Vec<String>> {
        Ok(Vec::new())
    }

    async fn subscribe(&self, _topic: p2p::DefraTopic) -> p2p::Result<bool> {
        Err(unreachable_transport())
    }

    async fn unsubscribe(&self, _topic: p2p::DefraTopic) -> p2p::Result<bool> {
        Err(unreachable_transport())
    }

    async fn publish(
        &self,
        topic: p2p::DefraTopic,
        _msg: p2p::PushLogBroadcast,
    ) -> p2p::Result<p2p::transport::MessageId> {
        self.publishes.fetch_add(1, Ordering::SeqCst);
        let document_topic = matches!(topic, p2p::DefraTopic::Document(_));
        match self.publish_fails {
            PublishFails::Transport => {
                return Err(p2p::Error::Transport("the transport is gone".to_string()));
            }
            PublishFails::CollectionTopic if !document_topic => {}
            PublishFails::DocumentTopic if document_topic => {}
            PublishFails::BothTopics => {}
            _ => return Ok(p2p::transport::MessageId::new("published".to_string())),
        }
        Err(p2p::Error::TopicPublish("InsufficientPeers".to_string()))
    }

    async fn topic_peers(&self, _topic: p2p::DefraTopic) -> p2p::Result<Vec<PeerId>> {
        Err(unreachable_transport())
    }

    async fn send_pushlog_response(
        &self,
        _token: Self::ResponseToken,
        _reply: PushLogReply,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_two_stream_request(
        &self,
        _peer_id: &PeerId,
        req: p2p::PushLogRequest,
    ) -> p2p::Result<PushLogReply> {
        let Some((acknowledged, requests)) = &self.replies else {
            return Err(unreachable_transport());
        };
        if let Some(store) = &self.require_selected_authority {
            assert!(store
                .selected_car_root_allowed(self.remote.as_str(), &req.cid)
                .await
                .unwrap());
        }
        let doc_id = req.doc_id.clone();
        requests
            .try_send(req)
            .expect("bounded test request capture");
        let mut index = 0;
        self.arrivals.rcu(|arrivals| {
            index = arrivals.len();
            let mut next = arrivals.clone();
            next.push(Instant::now());
            next
        });
        if self.failing_doc.as_deref() == Some(doc_id.as_str()) {
            return Err(p2p::Error::ConnectionClosed);
        }
        if let Some(hook) = &self.before_reply {
            hook(doc_id).await;
        }
        if let Some(script) = &self.script {
            if let Some(reply) = script(index).await {
                return reply;
            }
        }
        if let Some(store) = &self.remove_on_reply {
            store.delete_replicator(self.remote.as_str()).await.unwrap();
        }
        let mut reply = if *acknowledged {
            PushLogReply::success("selected-transfer")
        } else {
            PushLogReply::error("selected-transfer", "receiver refused the head")
        };
        reply.retry_after_ms = self.retry_after_ms;
        Ok(reply)
    }

    async fn send_doc_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: p2p::message::DocSyncRequest,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_branchable_sync_request(
        &self,
        _peer_id: &PeerId,
        _req: p2p::message::BranchableSyncRequest,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_car_response_token(
        &self,
        _token: Self::ResponseToken,
        _car_data: Vec<u8>,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_doc_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: p2p::message::DocSyncReply,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_branchable_sync_response_token(
        &self,
        _token: Self::ResponseToken,
        _reply: p2p::message::BranchableSyncReply,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn send_se_artifacts(
        &self,
        _peer_id: &PeerId,
        _req: p2p::message::PushSEArtifactsRequest,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn sync_blocks(
        &self,
        _root: cid::Cid,
        _providers: Vec<PeerId>,
        _missing: Vec<cid::Cid>,
    ) -> p2p::Result<p2p::QueryId> {
        Err(unreachable_transport())
    }

    async fn cancel_sync(&self, _query_id: p2p::QueryId) -> p2p::Result<bool> {
        Err(unreachable_transport())
    }

    async fn create_replicator(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn delete_replicator(&self, _peer_id: &PeerId) -> p2p::Result<()> {
        Err(unreachable_transport())
    }

    async fn list_replicators(&self) -> p2p::Result<Vec<p2p::ReplicatorInfo>> {
        self.replicators.clone().ok_or_else(unreachable_transport)
    }

    async fn get_replicator(&self, _peer_id: &PeerId) -> p2p::Result<Option<p2p::ReplicatorInfo>> {
        Err(unreachable_transport())
    }

    async fn remove_replicator_collections(
        &self,
        _peer_id: &PeerId,
        _collections: Vec<String>,
    ) -> p2p::Result<bool> {
        Err(unreachable_transport())
    }

    async fn shutdown(&self) -> p2p::Result<()> {
        Err(unreachable_transport())
    }
}

pub(super) trait BeforeReplyCallback:
    Fn(String) -> futures::future::BoxFuture<'static, ()>
{
}

impl<CallbackImplementation> BeforeReplyCallback for CallbackImplementation where
    CallbackImplementation: Fn(String) -> futures::future::BoxFuture<'static, ()> + ?Sized
{
}
