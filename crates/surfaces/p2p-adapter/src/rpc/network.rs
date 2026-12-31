//! The operations on the node's P2P network: its peers, replicators, P2P
//! collections and P2P documents. Each runs the function the HTTP route runs,
//! from [`crate::peer`], and answers its JSON.

use defra_core::{RequestContext, P2P_API_REFUSED};
use query::error::ErrorAnswer;
use serde::{Deserialize, Serialize};

use super::dispatch::{json, refused, RpcService};
use super::exact;
use super::frame::Failure;
use crate::{answer as answers, peer};
use crate::{ExplicitReplayCapabilityInput, P2PError, ReplicationFilters};

/// One operation on the node's P2P network with its arguments.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub enum NetworkOperation {
    /// The addresses peers reach the node at.
    PeerInfo,
    ShareableAddress,
    ActivePeers,
    SyncStatus,
    /// What the node knows of one peer.
    PeerDetails {
        peer_id: String,
    },
    Connect {
        addresses: Vec<String>,
    },
    Disconnect {
        addresses: Vec<String>,
    },
    ListReplicators,
    /// Replicates `collections`, or every one when it names none, to the peer
    /// the first address names.
    AddReplicator {
        addresses: Vec<String>,
        collections: Vec<String>,
        #[serde(default, deserialize_with = "exact::replication_filters")]
        filters: ReplicationFilters,
        #[serde(default, deserialize_with = "exact::replay_capabilities")]
        explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
    },
    /// Stops replicating `collections` to the peer `id`; none removes the
    /// whole replicator.
    DeleteReplicator {
        id: String,
        collections: Vec<String>,
    },
    ListP2pCollections,
    AddP2pCollections {
        names: Vec<String>,
    },
    DeleteP2pCollections {
        names: Vec<String>,
    },
    SyncBranchableCollection {
        collection_id: String,
    },
    SyncCollectionVersions {
        version_ids: Vec<String>,
    },
    ListP2pDocuments,
    AddP2pDocuments {
        doc_ids: Vec<String>,
    },
    DeleteP2pDocuments {
        doc_ids: Vec<String>,
    },
    /// `timeout` is a Go duration string.
    SyncDocuments {
        collection: String,
        doc_ids: Vec<String>,
        #[serde(default)]
        timeout: Option<String>,
    },
}

impl NetworkOperation {
    /// Whether losing the answer leaves something undecided.
    pub(super) fn may_write(&self) -> bool {
        match self {
            Self::Connect { .. }
            | Self::Disconnect { .. }
            | Self::AddReplicator { .. }
            | Self::DeleteReplicator { .. }
            | Self::AddP2pCollections { .. }
            | Self::DeleteP2pCollections { .. }
            | Self::SyncBranchableCollection { .. }
            | Self::SyncCollectionVersions { .. }
            | Self::AddP2pDocuments { .. }
            | Self::DeleteP2pDocuments { .. }
            | Self::SyncDocuments { .. } => true,
            Self::PeerInfo
            | Self::ShareableAddress
            | Self::ActivePeers
            | Self::SyncStatus
            | Self::PeerDetails { .. }
            | Self::ListReplicators
            | Self::ListP2pCollections
            | Self::ListP2pDocuments => false,
        }
    }
}

/// How an error of the core is answered: by its message, or by its kind.
type Answering = fn(&P2PError) -> ErrorAnswer;

/// The adapter reports the core's refusal to serve a peer as a failure of its
/// own, known by its text alone.
fn failed(answer: Answering, error: P2PError) -> Failure {
    let answer = answer(&error);
    match answer.message == P2P_API_REFUSED {
        true => refused(answer.message),
        false => answer.into(),
    }
}

fn refusal(error: P2PError) -> Failure {
    failed(answers::of_refusal, error)
}

fn failure(error: P2PError) -> Failure {
    failed(answers::of_failure, error)
}

fn unsynced(error: P2PError) -> Failure {
    failure(answers::sync_cause(error))
}

impl RpcService {
    /// The JSON answer of `operation`, empty where the HTTP route answers
    /// without a body.
    pub(super) async fn run_network(
        &self,
        context: &RequestContext,
        operation: NetworkOperation,
    ) -> Result<Vec<u8>, Failure> {
        // Operations that cannot be bound to the caller would check nothing.
        let Some(p2p) = self.p2p.bind_request(context) else {
            return Err(refused(P2P_API_REFUSED.to_owned()));
        };
        let p2p = p2p.as_ref();
        match operation {
            NetworkOperation::PeerInfo => json(&peer::peer_info(p2p).await.map_err(refusal)?),
            NetworkOperation::ShareableAddress => {
                let address = p2p.shareable_address().await.map_err(failure)?;
                json(&peer::ShareableAddress { address })
            }
            NetworkOperation::ActivePeers => json(&peer::active_peers(p2p).await.map_err(refusal)?),
            NetworkOperation::SyncStatus => json(&p2p.sync_status().await.map_err(failure)?),
            NetworkOperation::PeerDetails { peer_id } => {
                let peer_id = answers::peer_id(peer_id).map_err(Failure::from)?;
                json(&p2p.peer_details(&peer_id).await.map_err(failure)?)
            }
            NetworkOperation::Connect { addresses } => {
                peer::connect(p2p, &addresses).await.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::Disconnect { addresses } => {
                peer::disconnect(p2p, &addresses).await.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::ListReplicators => {
                json(&peer::list_replicators(p2p).await.map_err(refusal)?)
            }
            NetworkOperation::AddReplicator {
                addresses,
                collections,
                filters,
                explicit_replay_capabilities,
            } => {
                let extras = peer::ReplicatorExtras {
                    filters,
                    explicit_replay_capabilities,
                    expected_authorizer_did: context.identity().map(str::to_owned),
                };
                let added = peer::add_replicator(p2p, &addresses, &collections, extras).await;
                json(&added.map_err(refusal)?)
            }
            NetworkOperation::DeleteReplicator { id, collections } => {
                let deleted = peer::delete_replicator(p2p, &id, &collections).await;
                deleted.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::ListP2pCollections => {
                json(&peer::list_p2p_collections(p2p).await.map_err(refusal)?)
            }
            NetworkOperation::AddP2pCollections { names } => {
                let added = peer::add_p2p_collections(p2p, &names).await;
                added.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::DeleteP2pCollections { names } => {
                let deleted = peer::delete_p2p_collections(p2p, &names).await;
                deleted.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::SyncBranchableCollection { collection_id } => {
                let synced = peer::sync_branchable_collection(p2p, &collection_id).await;
                json(&synced.map_err(unsynced)?)
            }
            NetworkOperation::SyncCollectionVersions { version_ids } => {
                let synced = peer::sync_collection_versions(p2p, &version_ids).await;
                json(&synced.map_err(unsynced)?)
            }
            NetworkOperation::ListP2pDocuments => {
                json(&peer::list_p2p_documents(p2p).await.map_err(refusal)?)
            }
            NetworkOperation::AddP2pDocuments { doc_ids } => {
                let added = peer::add_p2p_documents(p2p, &doc_ids).await;
                added.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::DeleteP2pDocuments { doc_ids } => {
                let deleted = peer::delete_p2p_documents(p2p, &doc_ids).await;
                deleted.map_err(refusal)?;
                Ok(Vec::new())
            }
            NetworkOperation::SyncDocuments {
                collection,
                doc_ids,
                timeout,
            } => {
                let timeout = crate::parse_timeout(timeout.as_deref()).map_err(Failure::from)?;
                let synced = peer::sync_documents(p2p, &collection, &doc_ids, timeout).await;
                json(&synced.map_err(unsynced)?)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// A misspelt filter must not read as none, which replicates more.
    #[test]
    #[mantra_macros::req_test("defra.net.p2p_rpc.protocol")]
    fn a_replicator_with_a_field_no_operation_has_is_refused() {
        let decode = |filter: serde_json::Value, capability: serde_json::Value| {
            serde_json::from_value::<NetworkOperation>(json!({ "AddReplicator": {
                "addresses": [],
                "collections": [],
                "filters": { "Users": filter },
                "explicit_replay_capabilities": [capability],
            }}))
        };
        let filter = json!({ "Field": "name", "Value": "Ada" });
        let capability = json!({ "CollectionID": "c", "Capability": "t" });
        decode(filter.clone(), capability.clone()).unwrap();
        decode(json!({ "predicate": {} }), capability.clone()).unwrap();
        for (filter, capability) in [
            (
                json!({ "Field": "name", "Value": "Ada", "Extra": 1 }),
                capability,
            ),
            (
                filter,
                json!({ "CollectionID": "c", "Capability": "t", "Extra": 1 }),
            ),
        ] {
            let error = decode(filter, capability).unwrap_err().to_string();
            assert!(error.contains("unknown field `Extra`"), "{error}");
        }
    }
}
