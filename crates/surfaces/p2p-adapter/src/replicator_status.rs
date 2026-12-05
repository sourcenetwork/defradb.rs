use crate::{P2PError, P2PErrorExt as _, P2PResult};

/// Set status on whatever incarnation currently owns the peer, reading,
/// deciding and writing in one peerstore transaction.
pub async fn set_persisted_replicator_status<S>(
    peerstore: &storage::stores::Peerstore<S>,
    peer_id: &str,
    status: p2p::ReplicatorStatus,
) -> P2PResult<bool>
where
    S: storage::corekv::Store,
{
    update_status(peerstore, peer_id, None, status, false).await
}

/// Rewrite the row's status in one peerstore transaction
/// (`Peerstore::update_replicator_for_incarnation`); `true` once written.
async fn update_status<S>(
    peerstore: &storage::stores::Peerstore<S>,
    peer_id: &str,
    expected_incarnation: Option<u64>,
    status: p2p::ReplicatorStatus,
    require_no_markers: bool,
) -> P2PResult<bool>
where
    S: storage::corekv::Store,
{
    use storage::stores::peerstore::ReplicatorUpdate;
    let update = peerstore
        .update_replicator_for_incarnation(
            peer_id,
            expected_incarnation,
            require_no_markers,
            Box::new(move |bytes| {
                p2p::ReplicatorInfo::rewrite_status(bytes, status)
                    .map_err(|error| storage::corekv::Error::Serialization(error.to_string()))
            }),
        )
        .await
        .map_err(|error| P2PError::persistence(format!("failed to persist replicator: {error}")))?;
    match update {
        ReplicatorUpdate::Written => Ok(true),
        ReplicatorUpdate::Unchanged => Ok(false),
        ReplicatorUpdate::Refused(error) => Err(P2PError::internal(error.to_string())),
    }
}

/// Set status only while the failure's exact scope generation still owns the
/// peer. A late completion must not mark a recreated peer inactive or alter
/// the state after a newer head replaced the retry marker.
pub async fn set_persisted_replicator_status_for_scope_generation<S>(
    peerstore: &storage::stores::Peerstore<S>,
    peer_id: &str,
    doc_id: &str,
    collection_id: &str,
    generation: u64,
    status: p2p::ReplicatorStatus,
) -> P2PResult<bool>
where
    S: storage::corekv::Store,
{
    let Some(current_bytes) = peerstore
        .get_replicator(peer_id)
        .await
        .map_err(|error| P2PError::persistence(format!("failed to load replicator: {error}")))?
    else {
        return Ok(false);
    };

    let mut info = p2p::ReplicatorInfo::from_bytes(&current_bytes)
        .map_err(|error| P2PError::internal(format!("failed to decode replicator: {error}")))?;
    if !info.set_status_if_changed_now(status) {
        return Ok(false);
    }

    let updated_bytes = info.to_bytes().map_err(|error| {
        P2PError::internal(format!("failed to encode replicator status: {error}"))
    })?;
    peerstore
        .set_replicator_if_marker_generation(
            peer_id,
            doc_id,
            collection_id,
            generation,
            &current_bytes,
            &updated_bytes,
        )
        .await
        .map_err(|error| P2PError::persistence(format!("failed to persist replicator: {error}")))
}

/// Update retry-pass status only while `expected_incarnation` still owns the
/// peer, reading, deciding and writing in one peerstore transaction.
pub async fn set_persisted_replicator_status_for_incarnation<S>(
    peerstore: &storage::stores::Peerstore<S>,
    peer_id: &str,
    expected_incarnation: u64,
    status: p2p::ReplicatorStatus,
) -> P2PResult<bool>
where
    S: storage::corekv::Store,
{
    set_persisted_replicator_status_for_incarnation_with_marker_state(
        peerstore,
        peer_id,
        expected_incarnation,
        status,
        false,
    )
    .await
}

pub async fn set_persisted_replicator_status_for_incarnation_with_marker_state<S>(
    peerstore: &storage::stores::Peerstore<S>,
    peer_id: &str,
    expected_incarnation: u64,
    status: p2p::ReplicatorStatus,
    require_no_markers: bool,
) -> P2PResult<bool>
where
    S: storage::corekv::Store,
{
    update_status(
        peerstore,
        peer_id,
        Some(expected_incarnation),
        status,
        require_no_markers,
    )
    .await
}

pub async fn load_persisted_replicators<S>(
    peerstore: &storage::stores::Peerstore<S>,
) -> P2PResult<Vec<p2p::ReplicatorInfo>>
where
    S: storage::corekv::Store,
{
    let entries = peerstore
        .list_replicators()
        .await
        .map_err(|error| P2PError::persistence(format!("failed to list replicators: {error}")))?;

    let mut replicators = Vec::with_capacity(entries.len());
    for (peer_id, bytes) in entries {
        match p2p::ReplicatorInfo::from_bytes(&bytes) {
            Ok(info) => replicators.push(info),
            Err(error) => {
                tracing::warn!(
                    peer_id = %peer_id,
                    error = %error,
                    "skipping invalid persisted replicator"
                );
            }
        }
    }
    Ok(replicators)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use storage::RegolithStore;

    use super::*;

    #[nuclei::test]
    async fn status_update_persists_first_transition_only() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store);
        let info = p2p::ReplicatorInfo::new("peer-1", vec!["users".to_string()]).unwrap();
        peerstore
            .create_replicator(info.peer_id_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(info.peer_id_str())
            .await
            .unwrap()
            .unwrap();

        assert!(set_persisted_replicator_status(
            &peerstore,
            info.peer_id_str(),
            p2p::ReplicatorStatus::Inactive,
        )
        .await
        .unwrap());
        let inactive = p2p::ReplicatorInfo::from_bytes(
            &peerstore
                .get_replicator(info.peer_id_str())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(inactive.status, p2p::ReplicatorStatus::Inactive);
        assert_eq!(
            peerstore
                .get_replicator_incarnation(info.peer_id_str())
                .await
                .unwrap(),
            Some(incarnation),
            "status changes must not create a new peer incarnation"
        );

        assert!(!set_persisted_replicator_status(
            &peerstore,
            info.peer_id_str(),
            p2p::ReplicatorStatus::Inactive,
        )
        .await
        .unwrap());
        let repeated = p2p::ReplicatorInfo::from_bytes(
            &peerstore
                .get_replicator(info.peer_id_str())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(repeated.last_status_change, inactive.last_status_change);

        assert!(set_persisted_replicator_status(
            &peerstore,
            info.peer_id_str(),
            p2p::ReplicatorStatus::Active,
        )
        .await
        .unwrap());
    }

    #[nuclei::test]
    async fn scope_generation_fences_late_replicator_status_updates() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store);
        let info = p2p::ReplicatorInfo::new("peer-a", vec!["collection-a".to_string()]).unwrap();
        peerstore
            .create_replicator(info.peer_id_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let old_generation = peerstore
            .observe_push_head_with_generation("peer-a", "doc-a", "collection-a")
            .await
            .unwrap()
            .unwrap();

        assert!(set_persisted_replicator_status_for_scope_generation(
            &peerstore,
            "peer-a",
            "doc-a",
            "collection-a",
            old_generation,
            p2p::ReplicatorStatus::Inactive,
        )
        .await
        .unwrap());
        let inactive_bytes = peerstore.get_replicator("peer-a").await.unwrap().unwrap();

        let new_generation = peerstore
            .observe_push_head_with_generation("peer-a", "doc-a", "collection-a")
            .await
            .unwrap()
            .unwrap();
        assert!(new_generation > old_generation);
        assert!(!set_persisted_replicator_status_for_scope_generation(
            &peerstore,
            "peer-a",
            "doc-a",
            "collection-a",
            old_generation,
            p2p::ReplicatorStatus::Active,
        )
        .await
        .unwrap());
        assert_eq!(
            peerstore.get_replicator("peer-a").await.unwrap().unwrap(),
            inactive_bytes,
            "a late status update must leave the peer state unchanged"
        );
    }

    #[nuclei::test]
    async fn retry_status_requires_same_incarnation_and_no_pending_markers() {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store);
        let info = p2p::ReplicatorInfo::new("peer-fenced", vec!["users".to_string()]).unwrap();
        peerstore
            .create_replicator(info.peer_id_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(info.peer_id_str())
            .await
            .unwrap()
            .unwrap();
        peerstore
            .observe_push_head_with_generation(info.peer_id_str(), "doc", "users")
            .await
            .unwrap()
            .unwrap();

        assert!(
            !set_persisted_replicator_status_for_incarnation_with_marker_state(
                &peerstore,
                info.peer_id_str(),
                incarnation,
                p2p::ReplicatorStatus::Active,
                true,
            )
            .await
            .unwrap()
        );

        peerstore
            .delete_replicator(info.peer_id_str())
            .await
            .unwrap();
        peerstore
            .create_replicator(info.peer_id_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        assert!(!set_persisted_replicator_status_for_incarnation(
            &peerstore,
            info.peer_id_str(),
            incarnation,
            p2p::ReplicatorStatus::Inactive,
        )
        .await
        .unwrap());
        let current = p2p::ReplicatorInfo::from_bytes(
            &peerstore
                .get_replicator(info.peer_id_str())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(current.status, p2p::ReplicatorStatus::Active);
    }

    /// A replicator stored with no collections (Go persists one when it was
    /// added before any collection existed) comes back from storage and is
    /// listed by the registry the restore loops feed (#2702).
    #[test]
    fn a_persisted_replicator_with_no_collections_is_restored() {
        workers::block_on(async {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let peerstore = storage::stores::Peerstore::new(store);
            let info = p2p::ReplicatorInfo::from_raw("peer-empty".to_string(), vec![], vec![]);
            peerstore
                .create_replicator(info.peer_id_str(), &info.to_bytes().unwrap())
                .await
                .unwrap();

            let loaded = load_persisted_replicators(&peerstore).await.unwrap();
            assert_eq!(loaded.len(), 1);
            assert!(loaded[0].collections.is_empty());

            // The CLI and defra-node restore loops hand each row to the host,
            // which stores it with set_replicator_info.
            let registry = p2p::ReplicatorRegistry::new();
            for row in loaded {
                registry.set_replicator_info(row);
            }
            let listed: Vec<String> = registry
                .list_replicator_info()
                .iter()
                .map(|info| info.peer_id_str().to_string())
                .collect();
            assert_eq!(listed, vec!["peer-empty".to_string()]);
            assert!(!registry.is_any_replicator("peer-empty"));
        })
        .unwrap();
    }
}
