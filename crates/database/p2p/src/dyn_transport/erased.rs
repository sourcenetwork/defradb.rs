//! Private dyn-compatible bridge from any [`P2PTransport`] to [`super::DynTransport`].

use std::any::Any;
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

use super::{DynResponseToken, TransportFuture};

pub(super) trait ErasedTransport: Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;

    fn local_peer_id(&self) -> &PeerId;
    fn local_public_key_proto(&self) -> &[u8];
    fn sign(&self, data: &[u8]) -> Result<Vec<u8>>;

    fn dial<'a>(
        &'a self,
        peer_id: &'a PeerId,
        addrs: Vec<PeerAddr>,
    ) -> TransportFuture<'a, Result<()>>;

    fn disconnect<'a>(&'a self, peer_id: &'a PeerId) -> TransportFuture<'a, Result<()>>;

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)>;

    fn connected_peers<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerId>>>;

    fn inbound_budget<'a>(&'a self) -> TransportFuture<'a, Result<Vec<InboundClassSnapshot>>>;

    fn disconnect_gate<'a>(&'a self)
        -> TransportFuture<'a, Result<Option<DisconnectGateSnapshot>>>;

    fn fetch_stats<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerFetchStats>>>;

    fn peer_connection<'a>(
        &'a self,
        peer_id: &'a PeerId,
    ) -> TransportFuture<'a, Result<Option<PeerConnectionInfo>>>;

    fn listen_addresses<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerAddr>>>;

    fn poll_until_connected<'a>(
        &'a self,
        peer_id: &'a PeerId,
        timeout: Duration,
    ) -> TransportFuture<'a, Result<()>>;

    fn peer_addresses<'a>(&'a self) -> TransportFuture<'a, Result<Vec<String>>>;

    fn subscribe<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<bool>>;

    fn unsubscribe<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<bool>>;

    fn publish<'a>(
        &'a self,
        topic: DefraTopic,
        msg: PushLogBroadcast,
    ) -> TransportFuture<'a, Result<MessageId>>;

    fn publish_raw<'a>(
        &'a self,
        topic: String,
        data: Vec<u8>,
    ) -> TransportFuture<'a, Result<MessageId>>;

    fn max_raw_publish(&self) -> Option<usize>;

    fn subscribe_raw<'a>(&'a self, topic: String) -> TransportFuture<'a, Result<bool>>;

    fn register_pubsub_rpc_topic<'a>(&'a self, topic: String) -> TransportFuture<'a, Result<()>>;

    fn topic_peers<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<Vec<PeerId>>>;

    fn send_pushlog_response<'a>(
        &'a self,
        token: DynResponseToken,
        reply: PushLogReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_two_stream_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: PushLogRequest,
    ) -> TransportFuture<'a, Result<PushLogReply>>;

    fn send_doc_sync_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: DocSyncRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_branchable_sync_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: BranchableSyncRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_car_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        car_data: Vec<u8>,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_doc_sync_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        reply: DocSyncReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_branchable_sync_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        reply: BranchableSyncReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_se_artifacts<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: PushSEArtifactsRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_se_query_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: QuerySEArtifactsRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_se_query_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: QuerySEArtifactsReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_manage_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: ManageRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_manage_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: ManageReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_manage_query_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: ManageQueryRequest,
    ) -> TransportFuture<'a, Result<()>>;

    fn send_manage_query_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: ManageQueryReply,
    ) -> TransportFuture<'a, Result<()>>;

    fn sync_blocks<'a>(
        &'a self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> TransportFuture<'a, Result<QueryId>>;

    fn block_sync_success_is_durable(&self) -> bool;

    fn sync_blocks_within<'a>(
        &'a self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        held: HeldCids,
    ) -> TransportFuture<'a, Result<QueryId>>;

    fn cancel_sync<'a>(&'a self, query_id: QueryId) -> TransportFuture<'a, Result<bool>>;

    fn create_replicator<'a>(
        &'a self,
        peer_id: &'a PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'a, Result<()>>;

    fn create_replicator_info<'a>(
        &'a self,
        peer_id: &'a PeerId,
        info: ReplicatorInfo,
    ) -> TransportFuture<'a, Result<()>>;

    fn set_replicator_info_at<'a>(
        &'a self,
        peer_id: &'a PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removal: Option<Vec<String>>,
    ) -> TransportFuture<'a, Result<Option<ReplicatorInfo>>>;

    fn delete_replicator<'a>(&'a self, peer_id: &'a PeerId) -> TransportFuture<'a, Result<()>>;

    fn list_replicators<'a>(&'a self) -> TransportFuture<'a, Result<Vec<ReplicatorInfo>>>;

    fn get_replicator<'a>(
        &'a self,
        peer_id: &'a PeerId,
    ) -> TransportFuture<'a, Result<Option<ReplicatorInfo>>>;

    fn remove_replicator_collections<'a>(
        &'a self,
        peer_id: &'a PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'a, Result<bool>>;

    fn shutdown<'a>(&'a self) -> TransportFuture<'a, Result<()>>;
}

impl<T> ErasedTransport for T
where
    T: P2PTransport,
{
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn local_peer_id(&self) -> &PeerId {
        <T as P2PTransport>::local_peer_id(self)
    }

    fn local_public_key_proto(&self) -> &[u8] {
        <T as P2PTransport>::local_public_key_proto(self)
    }

    fn sign(&self, data: &[u8]) -> Result<Vec<u8>> {
        <T as P2PTransport>::sign(self, data)
    }

    fn dial<'a>(
        &'a self,
        peer_id: &'a PeerId,
        addrs: Vec<PeerAddr>,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::dial(self, peer_id, addrs)
    }

    fn disconnect<'a>(&'a self, peer_id: &'a PeerId) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::disconnect(self, peer_id)
    }

    fn parse_dial_addr(&self, addr: &str) -> Result<(PeerId, Vec<PeerAddr>)> {
        <T as P2PTransport>::parse_dial_addr(self, addr)
    }

    fn connected_peers<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerId>>> {
        <T as P2PTransport>::connected_peers(self)
    }

    fn inbound_budget<'a>(&'a self) -> TransportFuture<'a, Result<Vec<InboundClassSnapshot>>> {
        <T as P2PTransport>::inbound_budget(self)
    }

    fn disconnect_gate<'a>(
        &'a self,
    ) -> TransportFuture<'a, Result<Option<DisconnectGateSnapshot>>> {
        <T as P2PTransport>::disconnect_gate(self)
    }

    fn fetch_stats<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerFetchStats>>> {
        <T as P2PTransport>::fetch_stats(self)
    }

    fn peer_connection<'a>(
        &'a self,
        peer_id: &'a PeerId,
    ) -> TransportFuture<'a, Result<Option<PeerConnectionInfo>>> {
        <T as P2PTransport>::peer_connection(self, peer_id)
    }

    fn listen_addresses<'a>(&'a self) -> TransportFuture<'a, Result<Vec<PeerAddr>>> {
        <T as P2PTransport>::listen_addresses(self)
    }

    fn poll_until_connected<'a>(
        &'a self,
        peer_id: &'a PeerId,
        timeout: Duration,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::poll_until_connected(self, peer_id, timeout)
    }

    fn peer_addresses<'a>(&'a self) -> TransportFuture<'a, Result<Vec<String>>> {
        <T as P2PTransport>::peer_addresses(self)
    }

    fn subscribe<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<bool>> {
        <T as P2PTransport>::subscribe(self, topic)
    }

    fn unsubscribe<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<bool>> {
        <T as P2PTransport>::unsubscribe(self, topic)
    }

    fn publish<'a>(
        &'a self,
        topic: DefraTopic,
        msg: PushLogBroadcast,
    ) -> TransportFuture<'a, Result<MessageId>> {
        <T as P2PTransport>::publish(self, topic, msg)
    }

    fn publish_raw<'a>(
        &'a self,
        topic: String,
        data: Vec<u8>,
    ) -> TransportFuture<'a, Result<MessageId>> {
        <T as P2PTransport>::publish_raw(self, topic, data)
    }

    fn max_raw_publish(&self) -> Option<usize> {
        <T as P2PTransport>::max_raw_publish(self)
    }

    fn subscribe_raw<'a>(&'a self, topic: String) -> TransportFuture<'a, Result<bool>> {
        <T as P2PTransport>::subscribe_raw(self, topic)
    }

    fn register_pubsub_rpc_topic<'a>(&'a self, topic: String) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::register_pubsub_rpc_topic(self, topic)
    }

    fn topic_peers<'a>(&'a self, topic: DefraTopic) -> TransportFuture<'a, Result<Vec<PeerId>>> {
        <T as P2PTransport>::topic_peers(self, topic)
    }

    fn send_pushlog_response<'a>(
        &'a self,
        token: DynResponseToken,
        reply: PushLogReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token.into_inner::<T::ResponseToken>() {
            Ok(token) => <T as P2PTransport>::send_pushlog_response(self, token, reply),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_two_stream_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: PushLogRequest,
    ) -> TransportFuture<'a, Result<PushLogReply>> {
        <T as P2PTransport>::send_two_stream_request(self, peer_id, req)
    }

    fn send_doc_sync_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: DocSyncRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_doc_sync_request(self, peer_id, req)
    }

    fn send_branchable_sync_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: BranchableSyncRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_branchable_sync_request(self, peer_id, req)
    }

    fn send_car_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        car_data: Vec<u8>,
    ) -> TransportFuture<'a, Result<()>> {
        match token.into_inner::<T::ResponseToken>() {
            Ok(token) => <T as P2PTransport>::send_car_response_token(self, token, car_data),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_doc_sync_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        reply: DocSyncReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token.into_inner::<T::ResponseToken>() {
            Ok(token) => <T as P2PTransport>::send_doc_sync_response_token(self, token, reply),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_branchable_sync_response_token<'a>(
        &'a self,
        token: DynResponseToken,
        reply: BranchableSyncReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token.into_inner::<T::ResponseToken>() {
            Ok(token) => {
                <T as P2PTransport>::send_branchable_sync_response_token(self, token, reply)
            }
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_se_artifacts<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: PushSEArtifactsRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_se_artifacts(self, peer_id, req)
    }

    fn send_se_query_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: QuerySEArtifactsRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_se_query_request(self, peer_id, req)
    }

    fn send_se_query_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: QuerySEArtifactsReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token
            .map(DynResponseToken::into_inner::<T::ResponseToken>)
            .transpose()
        {
            Ok(token) => <T as P2PTransport>::send_se_query_response(self, peer_id, token, reply),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_manage_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: ManageRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_manage_request(self, peer_id, req)
    }

    fn send_manage_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: ManageReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token
            .map(DynResponseToken::into_inner::<T::ResponseToken>)
            .transpose()
        {
            Ok(token) => <T as P2PTransport>::send_manage_response(self, peer_id, token, reply),
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn send_manage_query_request<'a>(
        &'a self,
        peer_id: &'a PeerId,
        req: ManageQueryRequest,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::send_manage_query_request(self, peer_id, req)
    }

    fn send_manage_query_response<'a>(
        &'a self,
        peer_id: &'a PeerId,
        token: Option<DynResponseToken>,
        reply: ManageQueryReply,
    ) -> TransportFuture<'a, Result<()>> {
        match token
            .map(DynResponseToken::into_inner::<T::ResponseToken>)
            .transpose()
        {
            Ok(token) => {
                <T as P2PTransport>::send_manage_query_response(self, peer_id, token, reply)
            }
            Err(err) => Box::pin(async move { Err(err) }),
        }
    }

    fn sync_blocks<'a>(
        &'a self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
    ) -> TransportFuture<'a, Result<QueryId>> {
        <T as P2PTransport>::sync_blocks(self, root, providers, missing)
    }

    fn block_sync_success_is_durable(&self) -> bool {
        <T as P2PTransport>::block_sync_success_is_durable(self)
    }

    fn sync_blocks_within<'a>(
        &'a self,
        root: Cid,
        providers: Vec<PeerId>,
        missing: Vec<Cid>,
        max_depth: u32,
        held: HeldCids,
    ) -> TransportFuture<'a, Result<QueryId>> {
        <T as P2PTransport>::sync_blocks_within(self, root, providers, missing, max_depth, held)
    }

    fn cancel_sync<'a>(&'a self, query_id: QueryId) -> TransportFuture<'a, Result<bool>> {
        <T as P2PTransport>::cancel_sync(self, query_id)
    }

    fn create_replicator<'a>(
        &'a self,
        peer_id: &'a PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::create_replicator(self, peer_id, collections)
    }

    fn create_replicator_info<'a>(
        &'a self,
        peer_id: &'a PeerId,
        info: ReplicatorInfo,
    ) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::create_replicator_info(self, peer_id, info)
    }

    fn set_replicator_info_at<'a>(
        &'a self,
        peer_id: &'a PeerId,
        info: Option<ReplicatorInfo>,
        generation: u64,
        removal: Option<Vec<String>>,
    ) -> TransportFuture<'a, Result<Option<ReplicatorInfo>>> {
        <T as P2PTransport>::set_replicator_info_at(self, peer_id, info, generation, removal)
    }

    fn delete_replicator<'a>(&'a self, peer_id: &'a PeerId) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::delete_replicator(self, peer_id)
    }

    fn list_replicators<'a>(&'a self) -> TransportFuture<'a, Result<Vec<ReplicatorInfo>>> {
        <T as P2PTransport>::list_replicators(self)
    }

    fn get_replicator<'a>(
        &'a self,
        peer_id: &'a PeerId,
    ) -> TransportFuture<'a, Result<Option<ReplicatorInfo>>> {
        <T as P2PTransport>::get_replicator(self, peer_id)
    }

    fn remove_replicator_collections<'a>(
        &'a self,
        peer_id: &'a PeerId,
        collections: Vec<String>,
    ) -> TransportFuture<'a, Result<bool>> {
        <T as P2PTransport>::remove_replicator_collections(self, peer_id, collections)
    }

    fn shutdown<'a>(&'a self) -> TransportFuture<'a, Result<()>> {
        <T as P2PTransport>::shutdown(self)
    }
}
