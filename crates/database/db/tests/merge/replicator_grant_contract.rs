use super::super::hook::CompositeMergeHook;
use super::*;
use std::sync::atomic::{AtomicBool, Ordering};
use storage::RegolithStore;

struct Gate(Arc<AtomicBool>);

#[async_trait::async_trait]
impl CompositeMergeHook for Gate {
    fn uses_replicator_bypass(&self) -> bool {
        true
    }
    async fn on_protected_composite(
        &self,
        _doc: &str,
        _collection: &CollectionVersion,
        metadata: &BlockMetadata<'_>,
        _no_owner: bool,
    ) -> crate::Result<Option<MergeOutcome>> {
        Ok(
            if metadata.is_explicit_replicator || self.0.load(Ordering::Relaxed) {
                None
            } else {
                Some(MergeOutcome::retryable_skip("ordinary ACP denied"))
            },
        )
    }
}

#[cfg(not(feature = "p2p"))]
#[test]
fn a_peer_flag_without_a_grant_does_not_bypass_acp() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(crate::DB::from_arc(store.clone()).unwrap());
        let blocks = Arc::new(blockstore::DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks);
        handler.set_composite_merge_hook(Arc::new(Gate(Arc::new(AtomicBool::new(false)))));
        let definition = query::parse_sdl(
            r#"type Users @policy(id: "policy", resource: "users") { name: String }"#,
        )
        .unwrap()
        .remove(0);
        let collection = Collection::new(definition, storage::Crdts::default());
        let mut metadata = BlockMetadata::normal(
            "doc",
            collection.collection_id(),
            "creator",
            Some("sender"),
            true,
        );
        let txn = db.new_txn(false).await.unwrap();
        let outcome = handler
            .check_replicator_grant(
                &txn.systemstore().unwrap(),
                ReplicatorDecision::new(
                    Some(&collection),
                    &mut metadata,
                    "doc",
                    false,
                    &ReplicaStep::Gate,
                ),
            )
            .await
            .unwrap();
        assert_eq!(
            outcome,
            Some(MergeOutcome::retryable_skip("ordinary ACP denied"))
        );
        assert!(!metadata.allows_explicit_replay_for(collection.collection_id()));
    })
    .unwrap();
}

#[cfg(feature = "p2p")]
#[test]
fn a_revocation_after_the_grant_read_conflicts_the_mutation() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(crate::DB::from_arc(store.clone()).unwrap());
        let blocks = Arc::new(blockstore::DefraBlockstore::new(store, true));
        let handler = DbMergeHandler::new(db.clone(), blocks);
        let ordinary_permission = Arc::new(AtomicBool::new(false));
        handler.set_composite_merge_hook(Arc::new(Gate(ordinary_permission.clone())));
        let definition = query::parse_sdl(
            r#"type Users @policy(id: "policy", resource: "users") { name: String }"#,
        )
        .unwrap()
        .remove(0);
        let collection = Collection::new(definition.clone(), storage::Crdts::default());
        let info = p2p::ReplicatorInfo::from_raw(
            "sender".into(),
            vec![definition.collection_id.clone()],
            Vec::new(),
        );
        db.peerstore()
            .create_replicator("sender", &info.to_bytes().unwrap())
            .await
            .unwrap();
        let mut metadata = BlockMetadata::normal(
            "doc",
            &definition.collection_id,
            "creator",
            Some("sender"),
            true,
        );
        let txn = db.new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        assert!(handler
            .check_replicator_grant(
                &system,
                ReplicatorDecision::new(
                    Some(&collection),
                    &mut metadata,
                    "doc",
                    false,
                    &ReplicaStep::Gate
                )
            )
            .await
            .unwrap()
            .is_none());
        system
            .set(b"/grant-contract/result", b"merged")
            .await
            .unwrap();
        drop(system);
        db.peerstore().delete_replicator("sender").await.unwrap();
        let error = txn.commit().await.unwrap_err();
        assert!(
            error.is_txn_conflict(),
            "grant removal must invalidate the mutation: {error}"
        );

        let retry = db.new_txn(false).await.unwrap();
        let system = retry.systemstore().unwrap();
        assert!(handler
            .check_replicator_grant(
                &system,
                ReplicatorDecision::new(
                    Some(&collection),
                    &mut metadata,
                    "doc",
                    false,
                    &ReplicaStep::Gate
                )
            )
            .await
            .unwrap()
            .is_some());
        metadata.is_explicit_replicator = true;
        ordinary_permission.store(true, Ordering::Relaxed);
        assert!(
            handler
                .check_replicator_grant(
                    &system,
                    ReplicatorDecision::new(
                        Some(&collection),
                        &mut metadata,
                        "doc",
                        false,
                        &ReplicaStep::Gate
                    )
                )
                .await
                .unwrap()
                .is_none(),
            "ordinary ACP permission remains sufficient after revocation"
        );
        assert!(!metadata.allows_explicit_replay_for(collection.collection_id()));
    })
    .unwrap();
}
