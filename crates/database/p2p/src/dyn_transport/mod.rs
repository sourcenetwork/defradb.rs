//! Type-erased [`P2PTransport`] wrapper and response token.
//!
//! Erasing the concrete transport at construction time collapses the
//! per-transport monomorphization fan-out (`SyncCoordinator`, `Broadcaster`,
//! `PubsubKeyTransport`, `ReplicationStack`, adapters) into a single
//! `DynTransport` copy-set. `impl P2PTransport for DynTransport` forwards the
//! inner `Pin<Box<dyn Future>>` directly without an intermediate `async_trait`
//! wrapper, so async calls through `DynTransport` add zero heap allocations.
//! Inbound events that carry a concrete response token allocate one `Box` when
//! erased by [`crate::transport::TransportEvent::into_dyn`].

mod erased;
mod event;
#[cfg(test)]
mod tests;
mod token;

use std::any::Any;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Duration;

use cid::Cid;

use crate::error::Result;
use crate::message::{
    BranchableSyncReply, BranchableSyncRequest, DocSyncReply, DocSyncRequest, HeldCids,
    ManageQueryReply, ManageQueryRequest, ManageReply, ManageRequest, PushLogBroadcast,
    PushLogReply, PushLogRequest, PushSEArtifactsRequest, QuerySEArtifactsReply,
    QuerySEArtifactsRequest,
};
use crate::replicator::ReplicatorInfo;
use crate::topics::DefraTopic;
use crate::transport::{
    DisconnectGateSnapshot, InboundClassSnapshot, MessageId, P2PTransport, PeerAddr,
    PeerConnectionInfo, PeerFetchStats, PeerId,
};
use crate::QueryId;

use erased::ErasedTransport;
pub use token::DynResponseToken;

#[cfg(not(target_arch = "wasm32"))]
pub(crate) type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
#[cfg(target_arch = "wasm32")]
pub(crate) type TransportFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// A [`P2PTransport`] that erases the concrete implementation behind
/// `Arc<dyn ErasedTransport>`.
#[derive(Clone)]
pub struct DynTransport {
    inner: Arc<dyn ErasedTransport>,
}

impl DynTransport {
    /// Erase a concrete [`P2PTransport`] value without double-wrapping an
    /// existing [`DynTransport`].
    pub fn from_transport<T>(transport: T) -> Self
    where
        T: P2PTransport,
    {
        if let Some(existing) = (&transport as &dyn Any).downcast_ref::<Self>() {
            return existing.clone();
        }
        Self {
            inner: Arc::new(transport),
        }
    }

    /// Downcast the underlying erased transport to a concrete [`P2PTransport`]
    /// type.
    pub fn downcast_ref<T>(&self) -> Option<&T>
    where
        T: P2PTransport,
    {
        self.inner.as_any().downcast_ref::<T>()
    }
}

impl fmt::Debug for DynTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("DynTransport")
            .field("local_peer_id", self.inner.local_peer_id())
            .finish()
    }
}

impl P2PTransport for DynTransport {
    type ResponseToken = DynResponseToken;

    fn local_peer_id(&self) -> &PeerId {
        self.inner.local_peer_id()
    }

    fn local_public_key_proto(&self) -> &[u8] {
        self.inner.local_public_key_proto()
    }

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        self.inner.sign(data)
    }

    fn dial<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        addrs: Vec<PeerAddr>,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.dial(peer_id, addrs)
    }

    fn disconnect<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.disconnect(peer_id)
    }

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        self.inner.parse_dial_addr(addr)
    }

    fn connected_peers<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<PeerId>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.connected_peers()
    }

    fn inbound_budget<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<InboundClassSnapshot>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.inbound_budget()
    }

    fn disconnect_gate<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Option<DisconnectGateSnapshot>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.disconnect_gate()
    }

    fn fetch_stats<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<PeerFetchStats>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.fetch_stats()
    }

    fn peer_connection<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
    ) -> TransportFuture<'async_trait, Result<Option<PeerConnectionInfo>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.peer_connection(peer_id)
    }

    fn listen_addresses<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<PeerAddr>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.listen_addresses()
    }

    fn poll_until_connected<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        timeout: Duration,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.poll_until_connected(peer_id, timeout)
    }

    fn peer_addresses<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<String>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.peer_addresses()
    }

    fn subscribe<'life0, 'async_trait>(
        &'life0 self,
        topic: DefraTopic,
    ) -> TransportFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.subscribe(topic)
    }

    fn unsubscribe<'life0, 'async_trait>(
        &'life0 self,
        topic: DefraTopic,
    ) -> TransportFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.unsubscribe(topic)
    }

    fn publish<'life0, 'async_trait>(
        &'life0 self,
        topic: DefraTopic,
        msg: PushLogBroadcast,
    ) -> TransportFuture<'async_trait, Result<MessageId>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.publish(topic, msg)
    }

    fn publish_raw<'life0, 'async_trait>(
        &'life0 self,
        topic: String,
        data: Vec<u8>,
    ) -> TransportFuture<'async_trait, Result<MessageId>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.publish_raw(topic, data)
    }

    fn max_raw_publish(&self) -> Option<usize> {
        self.inner.max_raw_publish()
    }

    fn subscribe_raw<'life0, 'async_trait>(
        &'life0 self,
        topic: String,
    ) -> TransportFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.subscribe_raw(topic)
    }

    fn register_pubsub_rpc_topic<'life0, 'async_trait>(
        &'life0 self,
        topic: String,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.register_pubsub_rpc_topic(topic)
    }

    fn topic_peers<'life0, 'async_trait>(
        &'life0 self,
        topic: DefraTopic,
    ) -> TransportFuture<'async_trait, Result<Vec<PeerId>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.topic_peers(topic)
    }

    fn send_pushlog_response<'life0, 'async_trait>(
        &'life0 self,
        token: DynResponseToken,
        reply: PushLogReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_pushlog_response(token, reply)
    }

    fn send_two_stream_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: PushLogRequest,
    ) -> TransportFuture<'async_trait, Result<PushLogReply>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_two_stream_request(peer_id, req)
    }

    fn send_doc_sync_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: DocSyncRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_doc_sync_request(peer_id, req)
    }

    fn send_branchable_sync_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: BranchableSyncRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_branchable_sync_request(peer_id, req)
    }

    fn send_car_response_token<'life0, 'async_trait>(
        &'life0 self,
        token: DynResponseToken,
        car_data: Vec<u8>,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_car_response_token(token, car_data)
    }

    fn send_doc_sync_response_token<'life0, 'async_trait>(
        &'life0 self,
        token: DynResponseToken,
        reply: DocSyncReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_doc_sync_response_token(token, reply)
    }

    fn send_branchable_sync_response_token<'life0, 'async_trait>(
        &'life0 self,
        token: DynResponseToken,
        reply: BranchableSyncReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_branchable_sync_response_token(token, reply)
    }

    fn send_se_artifacts<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: PushSEArtifactsRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_se_artifacts(peer_id, req)
    }

    fn send_se_query_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: QuerySEArtifactsRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_se_query_request(peer_id, req)
    }

    fn send_se_query_response<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        token: Option<DynResponseToken>,
        reply: QuerySEArtifactsReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_se_query_response(peer_id, token, reply)
    }

    fn send_manage_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: ManageRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_manage_request(peer_id, req)
    }

    fn send_manage_response<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        token: Option<DynResponseToken>,
        reply: ManageReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_manage_response(peer_id, token, reply)
    }

    fn send_manage_query_request<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        req: ManageQueryRequest,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_manage_query_request(peer_id, req)
    }

    fn send_manage_query_response<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        token: Option<DynResponseToken>,
        reply: ManageQueryReply,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.send_manage_query_response(peer_id, token, reply)
    }

    fn sync_blocks<'life0, 'async_trait>(
        &'life0 self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> TransportFuture<'async_trait, Result<QueryId>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.sync_blocks(root, providers, missing)
    }

    fn block_sync_success_is_durable(&self) -> bool {
        self.inner.block_sync_success_is_durable()
    }

    fn sync_blocks_within<'life0, 'async_trait>(
        &'life0 self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        held: HeldCids,
    ) -> TransportFuture<'async_trait, Result<QueryId>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner
            .sync_blocks_within(root, providers, missing, max_depth, held)
    }

    fn cancel_sync<'life0, 'async_trait>(
        &'life0 self,
        query_id: QueryId,
    ) -> TransportFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.cancel_sync(query_id)
    }

    fn create_replicator<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.create_replicator(peer_id, collections)
    }

    fn create_replicator_info<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        info: ReplicatorInfo,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.create_replicator_info(peer_id, info)
    }

    fn set_replicator_info_at<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removal: Option<Vec<String>>,
    ) -> TransportFuture<'async_trait, Result<Option<ReplicatorInfo>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner
            .set_replicator_info_at(peer_id, info, generation, removal)
    }

    fn delete_replicator<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
    ) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.delete_replicator(peer_id)
    }

    fn list_replicators<'life0, 'async_trait>(
        &'life0 self,
    ) -> TransportFuture<'async_trait, Result<Vec<ReplicatorInfo>>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.list_replicators()
    }

    fn get_replicator<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
    ) -> TransportFuture<'async_trait, Result<Option<ReplicatorInfo>>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.get_replicator(peer_id)
    }

    fn remove_replicator_collections<'life0, 'life1, 'async_trait>(
        &'life0 self,
        peer_id: &'life1 PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'async_trait, Result<bool>>
    where
        'life0: 'async_trait,
        'life1: 'async_trait,
        Self: 'async_trait,
    {
        self.inner
            .remove_replicator_collections(peer_id, collections)
    }

    fn shutdown<'life0, 'async_trait>(&'life0 self) -> TransportFuture<'async_trait, Result<()>>
    where
        'life0: 'async_trait,
        Self: 'async_trait,
    {
        self.inner.shutdown()
    }
}
