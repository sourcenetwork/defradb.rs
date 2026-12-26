//! Token erasure for [`TransportEvent`].

use crate::transport::TransportEvent;

use super::DynResponseToken;

impl<ResponseToken> TransportEvent<ResponseToken>
where
    ResponseToken: Send + 'static,
{
    /// Erase the response token carried by request events into
    /// [`DynResponseToken`]. Allocates one `Box` for each inbound event that
    /// carries a reply token; token-less events pass through with no allocation.
    pub fn into_dyn(self) -> TransportEvent<DynResponseToken> {
        match self {
            TransportEvent::PeerConnected(peer_id) => TransportEvent::PeerConnected(peer_id),
            TransportEvent::PeerDisconnected(peer_id) => TransportEvent::PeerDisconnected(peer_id),
            TransportEvent::PeerLinkUp(peer_id) => TransportEvent::PeerLinkUp(peer_id),
            TransportEvent::PeerLinkDown(peer_id) => TransportEvent::PeerLinkDown(peer_id),
            TransportEvent::PushLogRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::PushLogRequest {
                peer_id,
                request,
                token: DynResponseToken::new(token),
            },
            TransportEvent::GossipMessage {
                propagation_source,
                message_id,
                topic,
                message,
            } => TransportEvent::GossipMessage {
                propagation_source,
                message_id,
                topic,
                message,
            },
            TransportEvent::GossipRawMessage {
                propagation_source,
                source,
                message_id,
                topic,
                data,
            } => TransportEvent::GossipRawMessage {
                propagation_source,
                source,
                message_id,
                topic,
                data,
            },
            TransportEvent::PeerSubscribed { peer_id, topic } => {
                TransportEvent::PeerSubscribed { peer_id, topic }
            }
            TransportEvent::PeerUnsubscribed { peer_id, topic } => {
                TransportEvent::PeerUnsubscribed { peer_id, topic }
            }
            TransportEvent::TopicMissed { topic, hub } => {
                TransportEvent::TopicMissed { topic, hub }
            }
            TransportEvent::PeersLearned { peer_id } => TransportEvent::PeersLearned { peer_id },
            TransportEvent::BlockSyncProgress {
                query_id,
                missing_count,
            } => TransportEvent::BlockSyncProgress {
                query_id,
                missing_count,
            },
            TransportEvent::BlockSyncComplete {
                query_id,
                success,
                cause,
                error,
                provider_busy,
            } => TransportEvent::BlockSyncComplete {
                query_id,
                success,
                cause,
                error,
                provider_busy,
            },
            TransportEvent::BlockSyncBlockReceived {
                query_id,
                cid,
                data,
            } => TransportEvent::BlockSyncBlockReceived {
                query_id,
                cid,
                data,
            },
            TransportEvent::TwoStreamRequest {
                peer_id,
                request,
                token,
                is_explicit_replicator,
                explicit_replay_authorization,
            } => TransportEvent::TwoStreamRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
                is_explicit_replicator,
                explicit_replay_authorization,
            },
            TransportEvent::DocSyncRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::DocSyncRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::DocSyncReply { peer_id, reply } => {
                TransportEvent::DocSyncReply { peer_id, reply }
            }
            TransportEvent::BranchableSyncRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::BranchableSyncRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::BranchableSyncReply { peer_id, reply } => {
                TransportEvent::BranchableSyncReply { peer_id, reply }
            }
            TransportEvent::CarFetchRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::CarFetchRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::CarFetchResponse {
                query_id,
                peer_id,
                root_cid,
                requested_cids,
                checkpoint_accepted,
                car_data,
            } => TransportEvent::CarFetchResponse {
                query_id,
                peer_id,
                root_cid,
                requested_cids,
                checkpoint_accepted,
                car_data,
            },
            TransportEvent::SEArtifactsReceived { peer_id, data } => {
                TransportEvent::SEArtifactsReceived { peer_id, data }
            }
            TransportEvent::SEQueryRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::SEQueryRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::SEQueryReply { peer_id, reply } => {
                TransportEvent::SEQueryReply { peer_id, reply }
            }
            TransportEvent::ManageRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::ManageRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::ManageReply { peer_id, reply } => {
                TransportEvent::ManageReply { peer_id, reply }
            }
            TransportEvent::ManageQueryRequest {
                peer_id,
                request,
                token,
            } => TransportEvent::ManageQueryRequest {
                peer_id,
                request,
                token: token.map(DynResponseToken::new),
            },
            TransportEvent::ManageQueryReply { peer_id, reply } => {
                TransportEvent::ManageQueryReply { peer_id, reply }
            }
            TransportEvent::Listening(addr) => TransportEvent::Listening(addr),
        }
    }
}
