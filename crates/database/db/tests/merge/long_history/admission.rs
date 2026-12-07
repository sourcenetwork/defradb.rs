use super::fixture::{make_handler, merge_turn, Handler, History};
use db::merge::merge_handler::{hook::CompositeMergeHook, DbMergeHandler};
use db::merge::MergeError;
use defra_core::merge::{BlockMetadata, MergeOutcome};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};

struct AdmissionHook(AtomicBool);

#[async_trait::async_trait]
impl CompositeMergeHook for AdmissionHook {
    async fn on_protected_composite(
        &self,
        argument_0: &str,
        argument_1: &schema::CollectionVersion,
        argument_2: &BlockMetadata<'_>,
        argument_3: bool,
    ) -> db::Result<Option<MergeOutcome>> {
        self.on_protected_composite_merge(argument_0, argument_1, argument_2, argument_3)
            .await
            .map_err(db::Error::from)
    }
}
impl AdmissionHook {
    pub(crate) async fn on_protected_composite_merge(
        &self,
        _: &str,
        _: &schema::CollectionVersion,
        _: &BlockMetadata<'_>,
        _: bool,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        Ok(
            (!self.0.load(Ordering::SeqCst))
                .then(|| MergeOutcome::retryable_skip("not registered")),
        )
    }
}

async fn admitted_roots(handler: &Handler) -> u64 {
    let txn = handler.db().new_txn(true).await.unwrap();
    let mut entries = txn
        .systemstore()
        .unwrap()
        .iterator(
            storage::corekv::IterOptions::new()
                .with_prefix(b"/merge-history/v1/admissions/".to_vec()),
        )
        .await
        .unwrap();
    let mut count = 0;
    while entries.next().await.unwrap().is_some() {
        count += 1;
    }
    entries.close().await.unwrap();
    count
}

async fn is_admitted(handler: &Handler, root: &cid::Cid) -> bool {
    let txn = handler.db().new_txn(true).await.unwrap();
    txn.systemstore()
        .unwrap()
        .get(format!("/merge-history/v1/admissions/{root}").as_bytes())
        .await
        .unwrap()
        .is_some()
}

struct ConcurrentAdmission {
    calls: std::sync::atomic::AtomicUsize,
    ready: regolith::sync::Barrier,
}

#[async_trait::async_trait]
impl CompositeMergeHook for ConcurrentAdmission {
    async fn on_protected_composite(
        &self,
        argument_0: &str,
        argument_1: &schema::CollectionVersion,
        argument_2: &BlockMetadata<'_>,
        argument_3: bool,
    ) -> db::Result<Option<MergeOutcome>> {
        self.on_protected_composite_merge(argument_0, argument_1, argument_2, argument_3)
            .await
            .map_err(db::Error::from)
    }
}
impl ConcurrentAdmission {
    pub(crate) async fn on_protected_composite_merge(
        &self,
        _: &str,
        _: &schema::CollectionVersion,
        _: &BlockMetadata<'_>,
        _: bool,
    ) -> Result<Option<MergeOutcome>, MergeError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) < 2 {
            self.ready.wait().await;
        }
        Ok(None)
    }
}

#[test]
fn concurrent_admissions_validate_the_last_free_slot() {
    workers::block_on(async {
        let initial = make_handler().await;
        let handler = DbMergeHandler::new_with_max_merge_depth(
            initial.db().clone(),
            initial.blockstore().clone(),
            8,
        );
        for index in 0..63 {
            let mut history = History::default();
            history
                .append(
                    handler.blockstore().as_ref(),
                    16,
                    &format!("occupied-{index}"),
                )
                .await;
            let mut root = history.root().clone();
            root.sender_peer = Some(format!("peer-{}", index / 16));
            assert_eq!(
                merge_turn(&handler, &root, false).await,
                MergeOutcome::Yielded
            );
        }
        let mut left = History::default();
        let mut right = History::default();
        left.append(handler.blockstore().as_ref(), 16, "left").await;
        right
            .append(handler.blockstore().as_ref(), 16, "right")
            .await;
        handler.set_composite_merge_hook(Arc::new(ConcurrentAdmission {
            calls: std::sync::atomic::AtomicUsize::new(0),
            ready: regolith::sync::Barrier::new(2),
        }));
        let (left, right) = futures::join!(
            merge_turn(&handler, left.root(), false),
            merge_turn(&handler, right.root(), false),
        );
        let outcomes = [left, right];
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| **outcome == MergeOutcome::Yielded)
                .count(),
            1
        );
        assert_eq!(
            outcomes
                .iter()
                .filter(|outcome| matches!(
                    outcome,
                    MergeOutcome::Skipped {
                        terminal: false,
                        ..
                    }
                ))
                .count(),
            1
        );
        assert_eq!(admitted_roots(&handler).await, 64);
    })
    .unwrap()
}

#[test]
fn an_unready_root_is_rejected_before_admission() {
    workers::block_on(async {
        let initial = make_handler().await;
        let handler = DbMergeHandler::new_with_max_merge_depth(
            initial.db().clone(),
            initial.blockstore().clone(),
            8,
        );
        handler.set_composite_merge_hook(Arc::new(AdmissionHook(AtomicBool::new(false))));
        let mut history = History::default();
        history
            .append(handler.blockstore().as_ref(), 32, "unregistered")
            .await;
        for batch in [false, true] {
            assert!(matches!(
                merge_turn(&handler, history.root(), batch).await,
                MergeOutcome::Skipped {
                    terminal: false,
                    ..
                }
            ));
            assert_eq!(admitted_roots(&handler).await, 0);
            let txn = handler.db().new_txn(true).await.unwrap();
            let mut keys =
                txn.systemstore()
                    .unwrap()
                    .iterator(storage::corekv::IterOptions::new().with_prefix(
                        format!("/merge-history/v1/{}/", history.root().cid).into_bytes(),
                    ))
                    .await
                    .unwrap();
            assert!(keys.next().await.unwrap().is_none());
        }
    })
    .unwrap()
}

#[test]
fn a_sender_cannot_occupy_every_history_slot() {
    workers::block_on(async {
        let initial = make_handler().await;
        let handler = DbMergeHandler::new_with_max_merge_depth(
            initial.db().clone(),
            initial.blockstore().clone(),
            8,
        );
        let mut first = None;
        for index in 0..16 {
            let mut history = History::default();
            history
                .append(handler.blockstore().as_ref(), 32, &format!("noisy-{index}"))
                .await;
            let mut root = history.root().clone();
            root.creator = format!("claimed-creator-{index}");
            assert_eq!(
                merge_turn(&handler, &root, false).await,
                MergeOutcome::Yielded
            );
            first.get_or_insert(root);
        }
        let mut waiting = History::default();
        waiting
            .append(handler.blockstore().as_ref(), 32, "waiting")
            .await;
        let result = merge_turn(&handler, waiting.root(), false).await;
        assert!(matches!(
            result,
            MergeOutcome::Skipped {
                terminal: false,
                ..
            }
        ));
        assert_eq!(admitted_roots(&handler).await, 16);
        let mut other = waiting.root().clone();
        other.sender_peer = Some("other-peer".into());
        assert_eq!(
            merge_turn(&handler, &other, false).await,
            MergeOutcome::Yielded
        );
        assert_eq!(admitted_roots(&handler).await, 17);
        super::fixture::converge(&handler, &first.unwrap(), false).await;
    })
    .unwrap()
}

#[test]
fn loss_of_root_eligibility_releases_existing_admission() {
    workers::block_on(async {
        let initial = make_handler().await;
        let handler = DbMergeHandler::new_with_max_merge_depth(
            initial.db().clone(),
            initial.blockstore().clone(),
            8,
        );
        let hook = Arc::new(AdmissionHook(AtomicBool::new(true)));
        handler.set_composite_merge_hook(hook.clone());
        let mut history = History::default();
        history
            .append(handler.blockstore().as_ref(), 32, "revoked")
            .await;
        assert_eq!(
            merge_turn(&handler, history.root(), false).await,
            MergeOutcome::Yielded
        );
        assert_eq!(admitted_roots(&handler).await, 1);
        hook.0.store(false, Ordering::SeqCst);
        for _ in 0..32 {
            merge_turn(&handler, history.root(), false).await;
            if admitted_roots(&handler).await == 0 {
                return;
            }
        }
        panic!("unready history retained its admission slot");
    })
    .unwrap()
}

#[test]
fn an_over_full_admission_index_recovers_after_idle_cleanup() {
    workers::block_on(async {
        let initial = make_handler().await;
        let handler = DbMergeHandler::new_with_max_merge_depth(
            initial.db().clone(),
            initial.blockstore().clone(),
            8,
        );
        let mut admitted = Vec::new();
        for index in 0..64 {
            let mut history = History::default();
            history
                .append(handler.blockstore().as_ref(), 16, &format!("full-{index}"))
                .await;
            let mut root = history.root().clone();
            root.sender_peer = Some(format!("peer-{}", index / 16));
            assert_eq!(
                merge_turn(&handler, &root, false).await,
                MergeOutcome::Yielded
            );
            admitted.push(root.cid);
        }
        let mut extra = Vec::new();
        for index in 0..2 {
            let mut history = History::default();
            history
                .append(handler.blockstore().as_ref(), 4, &format!("extra-{index}"))
                .await;
            extra.push(history.root().cid);
        }
        let txn = handler.db().new_txn(false).await.unwrap();
        let system = txn.systemstore().unwrap();
        for cid in &extra {
            system
                .set(
                    format!("/merge-history/v1/admissions/{cid}").as_bytes(),
                    b"null",
                )
                .await
                .unwrap();
            system
                .set(
                    format!("/merge-history/v1/{cid}/state").as_bytes(),
                    br#"{"top":0,"nodes":0,"doc":null,"outcome":null,"last_active_unix":1}"#,
                )
                .await
                .unwrap();
        }
        for cid in &admitted {
            let key = format!("/merge-history/v1/{cid}/state").into_bytes();
            let mut progress: serde_json::Value =
                serde_json::from_slice(&system.get(&key).await.unwrap().unwrap()).unwrap();
            progress["last_active_unix"] = serde_json::json!(1);
            system
                .set(&key, &serde_json::to_vec(&progress).unwrap())
                .await
                .unwrap();
        }
        drop(system);
        txn.force_commit().await.unwrap();
        assert_eq!(admitted_roots(&handler).await, 66);

        let mut waiting = History::default();
        waiting
            .append(handler.blockstore().as_ref(), 16, "waiting")
            .await;
        for _ in 0..2 {
            let before = admitted_roots(&handler).await;
            assert!(before >= 64, "the index must still be full for this turn");
            assert_eq!(
                merge_turn(&handler, waiting.root(), false).await,
                MergeOutcome::Yielded
            );
            assert!(
                !is_admitted(&handler, &waiting.root().cid).await,
                "a root was admitted while the index was over full"
            );
            assert!(
                admitted_roots(&handler).await <= before,
                "a turn on a full index only reclaims"
            );
        }
        super::fixture::converge(&handler, waiting.root(), false).await;
        assert_eq!(
            super::fixture::read_document(&handler, waiting.root())
                .await
                .unwrap()
                .get("score"),
            Some(&document::NormalValue::Int(16))
        );
    })
    .unwrap()
}
