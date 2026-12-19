//! Go's P2P client API (`PeerInfo`, `Connect`, `AddReplicator`, …) over a
//! node's [`P2POperations`]: the one implementation the HTTP server, the
//! node, FFI and WASM call. Each function checks its input and
//! answers with Go's texts and shapes; the transport work is the adapter's.

use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::{
    ExplicitReplayCapabilityInput, P2PError, P2POperations, P2pDocumentRequest, ReplicationFilters,
    TransportPeerId,
};

/// Why a peer operation was refused. Each variant's text is Go's, or the
/// underlying message unchanged.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The adapter refused the operation. The text is its message alone,
    /// without the category, which an edge may still map to a status.
    #[error("{}", refusal_message(.0))]
    Refused(#[source] P2PError),
    /// The request was refused before it reached the adapter.
    #[error("{0}")]
    Request(String),
    /// The node was started without a network. Go's `ErrNoP2P`.
    #[error("no p2p system configured")]
    NoP2P,
}

fn null_as_empty_vec<'de, D>(deserializer: D) -> std::result::Result<Vec<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    Ok(Option::<Vec<String>>::deserialize(deserializer)?.unwrap_or_default())
}

/// A peer this node pushes collections to: Go's `client.Replicator`, whose
/// fields marshal capitalised.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Replicator {
    #[serde(rename = "ID")]
    pub id: String,
    #[serde(rename = "Addresses", default, deserialize_with = "null_as_empty_vec")]
    pub addresses: Vec<String>,
    #[serde(
        rename = "CollectionIDs",
        default,
        deserialize_with = "null_as_empty_vec"
    )]
    pub collection_ids: Vec<String>,
    /// Active is 0, inactive is 1, as Go's `client.ReplicatorStatus`.
    #[serde(rename = "Status", default)]
    pub status: u8,
    #[serde(rename = "LastStatusChange", default)]
    pub last_status_change: String,
    /// Rust-only: the filter each filtered collection replicates through.
    #[serde(
        rename = "Filters",
        default,
        skip_serializing_if = "serde_json::Map::is_empty"
    )]
    pub filters: serde_json::Map<String, serde_json::Value>,
}

/// Go's `ErrAddressesEmpty`.
pub const ADDRESSES_EMPTY: &str = "addresses cannot be empty";

/// A transport refusal as the client sees it: its message, unchanged.
pub fn refused(error: P2PError) -> crate::Error {
    match error {
        P2PError::Peer(_) => error,
        cause => Error::Refused(cause).into(),
    }
}

fn refusal_message(error: &P2PError) -> &dyn std::fmt::Display {
    match error {
        P2PError::Unauthorized(message)
        | P2PError::NotFound(message)
        | P2PError::InvalidInput(message)
        | P2PError::Unsupported(message)
        | P2PError::Transport(message)
        | P2PError::Internal(message) => message,
        cause => cause,
    }
}

/// The Rust-only parts of an `AddReplicator`: filtered replication, explicit
/// replay capabilities, and the DID that must authorize the replicator.
#[derive(Clone, Debug, Default)]
pub struct ReplicatorExtras {
    pub filters: ReplicationFilters,
    pub explicit_replay_capabilities: Vec<ExplicitReplayCapabilityInput>,
    pub expected_authorizer_did: Option<String>,
}

/// Go's `PeerInfo`: every listen address, each one naming this node.
pub async fn peer_info<P>(p2p: &P) -> crate::Result<Vec<String>>
where
    P: P2POperations + ?Sized,
{
    peer_info_with_id(p2p).await.map(|(_, addresses)| addresses)
}

/// The local peer ID and every listen address, each one naming this node.
pub async fn peer_info_with_id<P>(p2p: &P) -> crate::Result<(String, Vec<String>)>
where
    P: P2POperations + ?Sized,
{
    let peer_id = p2p.local_peer_id().await.map_err(refused)?;
    let addresses = p2p.listen_addresses().await.map_err(refused)?;
    Ok((peer_id, addresses))
}

/// Go's `ActivePeers`.
pub async fn active_peers<P>(p2p: &P) -> crate::Result<Vec<String>>
where
    P: P2POperations + ?Sized,
{
    p2p.connected_peers().await.map_err(refused)
}

fn addresses_given(addresses: &[String]) -> std::result::Result<(), Error> {
    match addresses.iter().any(|address| address.trim().is_empty()) || addresses.is_empty() {
        true => Err(Error::Request(ADDRESSES_EMPTY.to_owned())),
        false => Ok(()),
    }
}

/// Go's `Connect`.
pub async fn connect<P>(p2p: &P, addresses: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    addresses_given(addresses)?;
    for address in addresses {
        p2p.connect_peer(address).await.map_err(refused)?;
    }
    Ok(())
}

/// Go's `Disconnect`.
pub async fn disconnect<P>(p2p: &P, addresses: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    addresses_given(addresses)?;
    for address in addresses {
        p2p.disconnect_peer(address).await.map_err(refused)?;
    }
    Ok(())
}

/// A canonical raw transport peer id for an admission call, refused with the
/// message the node's own allowlist gives that entry at start: a runtime
/// admission and `net.pinc_allowed_peers` then refuse the same ids alike.
fn admission_peer(peer_id: &str) -> crate::Result<TransportPeerId> {
    #[cfg(feature = "pinc")]
    {
        defra_pinc::check_allowed_peer(peer_id)
            .map_err(|error| refused(P2PError::InvalidInput(error.to_string())))?;
    }
    TransportPeerId::new(peer_id.trim()).map_err(refused)
}

/// Authorize the peer `peer_id` to open an inbound connection while the node
/// runs, without a restart. Rust-only: Go's client has no such call.
///
/// Widens who may connect in; it does not dial, connect to, or disconnect
/// from the peer. On a transport that already accepts every inbound peer the
/// allowlist is unchanged, but a revocation of the peer is lifted, so lifting
/// one still needs the authority that could impose it, which the adapter
/// resolves from the caller's node access control, not from this call.
pub async fn allow_peer<P>(p2p: &P, peer_id: &str) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    let peer_id = admission_peer(peer_id)?;
    p2p.allow_peer(&peer_id).await.map_err(refused)
}

/// Bar the peer `peer_id` in both directions while the node runs, without a
/// restart, as [`P2POperations::deny_peer`] specifies. Rust-only: Go's client
/// has no such call.
///
/// Destructive: [`allow_peer`] lifts the bar but does not restore the peer's
/// replicator registration, which a denial drops, because otherwise this node
/// would keep dialling a peer it has barred.
pub async fn deny_peer<P>(p2p: &P, peer_id: &str) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    let peer_id = admission_peer(peer_id)?;
    p2p.deny_peer(&peer_id).await.map_err(refused)
}

/// Go's `AddReplicator`: the peer is the one `addresses` name.
pub async fn add_replicator<P>(
    p2p: &P,
    addresses: &[String],
    collections: &[String],
    extras: ReplicatorExtras,
) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.add_replicator(
        collections.to_vec(),
        addresses.first().map(String::as_str),
        extras.filters,
        extras.explicit_replay_capabilities,
        extras.expected_authorizer_did.as_deref(),
    )
    .await
    .map_err(refused)
}

/// Go's `DeleteReplicator`.
pub async fn delete_replicator<P>(p2p: &P, id: &str, collections: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.remove_replicator(collections.to_vec(), Some(id))
        .await
        .map_err(refused)
}

/// Go's `ListReplicators`.
pub async fn list_replicators<P>(p2p: &P) -> crate::Result<Vec<Replicator>>
where
    P: P2POperations + ?Sized,
{
    let replicators = p2p.get_replicators().await.map_err(refused)?;
    Ok(replicators
        .into_iter()
        .map(|replicator| Replicator {
            id: replicator.id.unwrap_or_default(),
            addresses: replicator.addresses,
            collection_ids: replicator.collections,
            status: replicator.status.unwrap_or(0),
            last_status_change: replicator
                .last_status_change
                .unwrap_or_else(|| "0001-01-01T00:00:00Z".to_owned()),
            filters: match serde_json::to_value(replicator.filters) {
                Ok(serde_json::Value::Object(filters)) => filters,
                _ => serde_json::Map::new(),
            },
        })
        .collect())
}

/// Go's `AddP2PCollections`.
pub async fn add_p2p_collections<P>(p2p: &P, names: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.add_collections(names.to_vec()).await.map_err(refused)
}

/// Go's `DeleteP2PCollections`.
pub async fn delete_p2p_collections<P>(p2p: &P, names: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.remove_collections(names.to_vec())
        .await
        .map_err(refused)
}

/// Go's `ListP2PCollections`.
pub async fn list_p2p_collections<P>(p2p: &P) -> crate::Result<Vec<String>>
where
    P: P2POperations + ?Sized,
{
    p2p.get_collections().await.map_err(refused)
}

fn documents(doc_ids: &[String]) -> Vec<P2pDocumentRequest> {
    doc_ids
        .iter()
        .map(|doc_id| P2pDocumentRequest {
            collection: String::new(),
            doc_id: doc_id.clone(),
        })
        .collect()
}

/// Go's `AddP2PDocuments`.
pub async fn add_p2p_documents<P>(p2p: &P, doc_ids: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.add_documents(documents(doc_ids)).await.map_err(refused)
}

/// Go's `DeleteP2PDocuments`.
pub async fn delete_p2p_documents<P>(p2p: &P, doc_ids: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.remove_documents(documents(doc_ids))
        .await
        .map_err(refused)
}

/// Go's `ListP2PDocuments`.
pub async fn list_p2p_documents<P>(p2p: &P) -> crate::Result<Vec<String>>
where
    P: P2POperations + ?Sized,
{
    let documents = p2p.get_documents().await.map_err(refused)?;
    Ok(documents
        .into_iter()
        .map(|document| document.doc_id)
        .collect())
}

/// Go's `SyncDocuments`: fetch the heads of `doc_ids` from connected peers
/// within `timeout`, or the adapter's default when none is given.
pub async fn sync_documents<P>(
    p2p: &P,
    collection: &str,
    doc_ids: &[String],
    timeout: Option<Duration>,
) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.sync_documents(collection, doc_ids.to_vec(), timeout)
        .await
        .map_err(refused)
}

/// Go's `SyncCollectionVersions`: fetch collection versions from connected peers.
pub async fn sync_collection_versions<P>(p2p: &P, version_ids: &[String]) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.sync_collection_versions(version_ids.to_vec())
        .await
        .map_err(refused)
}

/// Go's `SyncBranchableCollection`: fetch a branchable collection's history.
pub async fn sync_branchable_collection<P>(p2p: &P, collection_id: &str) -> crate::Result<()>
where
    P: P2POperations + ?Sized,
{
    p2p.sync_branchable_collection(collection_id)
        .await
        .map_err(refused)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(feature = "pinc")]
    #[test]
    fn typed_network_cause_survives_peer_mapping() {
        let error = refused(P2PError::from(p2p::Error::ResponseTimeout));
        assert_eq!(error.to_string(), "response timeout");
        let P2PError::Peer(peer_error) = error else {
            panic!("expected a peer refusal");
        };
        let Error::Refused(P2PError::Network(source)) = *peer_error else {
            panic!("expected the original network cause");
        };
        assert!(matches!(source.cause(), p2p::Error::ResponseTimeout));
    }

    #[test]
    fn empty_addresses_are_refused_with_go_text() {
        assert_eq!(
            addresses_given(&[]).unwrap_err().to_string(),
            ADDRESSES_EMPTY
        );
        assert_eq!(
            addresses_given(&[" ".to_owned()]).unwrap_err().to_string(),
            ADDRESSES_EMPTY
        );
        assert!(addresses_given(&[
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:1"
                .to_owned()
        ])
        .is_ok());
    }

    /// A peer id an admission call refuses reads as the node's own allowlist
    /// would refuse it at start, so a host reports one message for both.
    #[cfg(feature = "pinc")]
    #[test]
    #[mantra_macros::req_test("defra.node.p2p_peer_admission")]
    fn a_malformed_peer_id_is_refused_as_the_allowlist_refuses_it() {
        let malformed = "not-a-peer";
        let startup = defra_pinc::check_allowed_peer(malformed)
            .unwrap_err()
            .to_string();
        assert_eq!(admission_peer(malformed).unwrap_err().to_string(), startup);

        let peer = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
        assert_eq!(admission_peer(peer).unwrap().as_str(), peer);
        assert_eq!(admission_peer(&format!(" {peer} ")).unwrap().as_str(), peer);

        let padded_malformed = " not-a-peer ";
        let padded_startup = defra_pinc::check_allowed_peer(padded_malformed)
            .unwrap_err()
            .to_string();
        assert_eq!(
            admission_peer(padded_malformed).unwrap_err().to_string(),
            padded_startup
        );
        assert!(
            padded_startup.starts_with("invalid pinc allowlist entry  not-a-peer :"),
            "{padded_startup}"
        );
    }

    #[test]
    fn a_refusal_reads_as_the_adapter_message_alone() {
        let refusals = [
            P2PError::InvalidInput("bad".to_owned()),
            P2PError::NotFound("bad".to_owned()),
            P2PError::Unauthorized("bad".to_owned()),
            P2PError::Unsupported("bad".to_owned()),
            P2PError::Transport("bad".to_owned()),
            P2PError::Internal("bad".to_owned()),
        ];
        for refusal in refusals {
            assert_eq!(refused(refusal.clone()).to_string(), "bad");
            assert_eq!(refused(refusal.clone()), Error::Refused(refusal).into());
        }
    }

    #[test]
    fn a_go_replicator_with_no_collections_decodes() {
        // Go's nil slices marshal as `null`: a replicator with no
        // collections lists that way after a restart.
        let replicator: Replicator = serde_json::from_str(
            r#"{"ID":"peer","Addresses":null,"CollectionIDs":null,"Status":0,"LastStatusChange":""}"#,
        )
        .unwrap();
        assert!(replicator.collection_ids.is_empty());
        assert!(replicator.addresses.is_empty());
    }
}
