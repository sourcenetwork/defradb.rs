use std::sync::Arc;
use storage::corekv::Store;
use storage::stores::{Peerstore, RetryInfo, RetrySchedule, RetryScope};
use storage::RegolithStore;
use web_time::{SystemTime, UNIX_EPOCH};

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[test]
fn clock_rollback_does_not_extend_receiver_backpressure() {
    let mut recorded = RetryInfo::new_initial();
    recorded.deferred_at_unix = now() + 3600;
    recorded.not_before_unix = recorded.deferred_at_unix + 2;
    recorded.next_retry_unix = recorded.not_before_unix;
    let restored = RetryInfo::from_bytes(&recorded.to_bytes().unwrap()).unwrap();
    assert_eq!(restored.not_before_unix, 0);
    assert!(restored.is_backpressure_elapsed());
    assert!(restored.is_due());
}

#[test]
fn retry_schedule_rejects_empty_and_zero_intervals() {
    for intervals in [vec![], vec![0], vec![1, 0, 3]] {
        assert!(RetrySchedule::new(intervals).is_err());
    }
}

#[test]
fn custom_intervals_advance_and_repeat_the_last_cap() {
    let schedule = RetrySchedule::new(vec![1, 8, 100]).unwrap();
    let mut info = RetryInfo::new_initial();
    for (attempt, cap) in [1, 8, 100, 100].into_iter().enumerate() {
        let before = now();
        info.bump_with_schedule("peer", &schedule);
        assert!(info.next_retry_unix >= before + (cap / 2).max(1));
        assert!(info.next_retry_unix <= now() + cap);
        assert_eq!(info.num_retries, attempt as u32 + 1);
    }
}

#[test]
fn default_schedule_preserves_existing_deadlines() {
    for attempt in 0..10 {
        let mut default = RetryInfo::new_initial();
        default.num_retries = attempt;
        let mut explicit = default.clone();
        let before = now();
        default.bump_for("peer");
        explicit.bump_with_schedule("peer", &RetrySchedule::default());
        assert!(explicit.next_retry_unix.abs_diff(default.next_retry_unix) <= now() - before);
        assert_eq!(default.num_retries, explicit.num_retries);
    }
}

#[test]
fn retry_counter_and_deadline_saturate_instead_of_overflowing() {
    let mut info = RetryInfo::new_initial();
    info.num_retries = u32::MAX;
    info.bump_with_schedule("peer", &RetrySchedule::new(vec![u64::MAX]).unwrap());
    assert_eq!(info.num_retries, u32::MAX);
    assert!(info.next_retry_unix > now());
}

async fn info(peerstore: &Peerstore) -> RetryInfo {
    RetryInfo::from_bytes(&peerstore.get_retry_info("peer").await.unwrap().unwrap()).unwrap()
}

#[test]
fn no_hint_registration_preserves_supplied_rung_and_cursor() {
    workers::block_on(async {
        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        let mut requested = RetryInfo::new_initial();
        requested.num_retries = 3;
        requested.dispatch_after = Some((RetryScope::Document, "doc".to_string()));
        peerstore
            .record_push_failure("peer", "doc", "collection", &requested.to_bytes().unwrap())
            .await
            .unwrap();
        let actual = info(&peerstore).await;
        assert_eq!(actual.num_retries, 4);
        assert_eq!(
            actual.dispatch_after,
            Some((RetryScope::Document, "doc".to_string()))
        );
    })
    .unwrap()
}

#[test]
fn receiver_hint_preserves_existing_retry_progress() {
    workers::block_on(async {
        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        let mut requested = RetryInfo::new_initial();
        requested.num_retries = 3;
        requested.dispatch_after = Some((RetryScope::Document, "doc".to_string()));
        peerstore
            .record_push_failure("peer", "doc", "collection", &requested.to_bytes().unwrap())
            .await
            .unwrap();
        let before = info(&peerstore).await;
        let received_at = now();
        assert!(peerstore
            .record_retry_after("peer", std::time::Duration::from_secs(45))
            .await
            .unwrap());
        let hinted = info(&peerstore).await;
        assert_eq!(hinted.num_retries, before.num_retries);
        assert_eq!(hinted.dispatch_after, before.dispatch_after);
        assert!(hinted.not_before_unix >= received_at + 45);
        peerstore.activate_retry_peer("peer").await.unwrap();
        assert_eq!(
            info(&peerstore).await.next_retry_unix,
            hinted.not_before_unix
        );
        peerstore.delete_replicator("peer").await.unwrap();
        assert!(!peerstore
            .record_retry_after("peer", std::time::Duration::from_secs(45))
            .await
            .unwrap());
        assert!(peerstore.get_retry_info("peer").await.unwrap().is_none());
    })
    .unwrap()
}

#[test]
fn ordinary_delay_does_not_install_receiver_backpressure() {
    workers::block_on(async {
        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        peerstore
            .observe_push_head("peer", "doc", "collection")
            .await
            .unwrap();
        peerstore
            .reschedule_retry_peer("peer", Some(std::time::Duration::from_secs(2)), None)
            .await
            .unwrap();
        assert_eq!(info(&peerstore).await.not_before_unix, 0);
        peerstore.activate_retry_peer("peer").await.unwrap();
        assert!(info(&peerstore).await.is_due());

        peerstore
            .record_retry_after("peer", std::time::Duration::from_secs(45))
            .await
            .unwrap();
        let deadline = info(&peerstore).await.not_before_unix;
        peerstore
            .reschedule_retry_peer("peer", Some(std::time::Duration::from_secs(2)), None)
            .await
            .unwrap();
        assert_eq!(info(&peerstore).await.next_retry_unix, deadline);
    })
    .unwrap()
}

#[test]
fn retry_after_registration_survives_reopen_and_cannot_be_shortened() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RegolithStore::open(dir.path()).unwrap());
        let peerstore = Peerstore::new(store.clone());
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        let mut requested = RetryInfo::new_initial();
        requested.defer_for_hint(std::time::Duration::from_secs(45));
        let deadline = requested.not_before_unix;
        peerstore
            .record_push_failure("peer", "doc", "collection", &requested.to_bytes().unwrap())
            .await
            .unwrap();
        requested.defer_for_hint(std::time::Duration::from_millis(1));
        peerstore
            .record_push_failure(
                "peer",
                "other",
                "collection",
                &requested.to_bytes().unwrap(),
            )
            .await
            .unwrap();
        peerstore.activate_retry_peer("peer").await.unwrap();
        assert_eq!(info(&peerstore).await.next_retry_unix, deadline);
        drop(peerstore);
        store.close().await.unwrap();
        drop(store);
        let reopened = Arc::new(RegolithStore::open(dir.path()).unwrap());
        let peerstore = Peerstore::new(reopened.clone());
        assert_eq!(info(&peerstore).await.not_before_unix, deadline);
        assert!(!info(&peerstore).await.is_due());
        drop(peerstore);
        reopened.close().await.unwrap();
    })
    .unwrap()
}

#[test]
fn last_scope_ack_preserves_peer_hint_until_expiry_or_forget() {
    workers::block_on(async {
        use storage::corekv::Key;
        use storage::keys::peerstore::ReplicatorRetryIDKey;

        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        peerstore
            .observe_push_head("peer", "doc", "collection")
            .await
            .unwrap();
        peerstore
            .record_retry_after("peer", std::time::Duration::from_secs(45))
            .await
            .unwrap();
        let deadline = info(&peerstore).await.not_before_unix;
        let doc_generation = peerstore.get_retry_documents("peer").await.unwrap()[0].generation;
        assert!(peerstore
            .complete_retry_scope("peer", "doc", "collection", false, doc_generation, &[])
            .await
            .unwrap());
        peerstore.clear_retry_peer("peer").await.unwrap();
        assert!(peerstore
            .get_retry_documents("peer")
            .await
            .unwrap()
            .is_empty());
        assert_eq!(info(&peerstore).await.not_before_unix, deadline);
        peerstore
            .observe_push_head("peer", "new", "collection")
            .await
            .unwrap();
        assert!(!info(&peerstore).await.is_backpressure_elapsed());
        let new_generation = peerstore.get_retry_documents("peer").await.unwrap()[0].generation;
        assert!(peerstore
            .complete_retry_scope("peer", "new", "collection", false, new_generation, &[])
            .await
            .unwrap());

        // Move only the persisted deadline into the past; no wall-clock sleep.
        let mut expired = info(&peerstore).await;
        expired.not_before_unix = 1;
        let mut txn = peerstore.new_txn(false).await.unwrap();
        txn.set(
            &ReplicatorRetryIDKey::new("peer").bytes(),
            &expired.to_bytes().unwrap(),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();
        peerstore.clear_retry_peer("peer").await.unwrap();
        assert!(peerstore.get_retry_info("peer").await.unwrap().is_none());

        peerstore
            .observe_push_head("peer", "doc", "collection")
            .await
            .unwrap();
        peerstore
            .record_retry_after("peer", std::time::Duration::from_secs(45))
            .await
            .unwrap();
        peerstore.delete_replicator("peer").await.unwrap();
        assert!(peerstore.get_retry_info("peer").await.unwrap().is_none());
    })
    .unwrap()
}

#[test]
fn configured_schedule_survives_scope_updates_and_reopen() {
    workers::block_on(async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(RegolithStore::open(dir.path()).unwrap());
        let peerstore = Peerstore::new(store.clone())
            .with_retry_schedule(RetrySchedule::new(vec![1, 600]).unwrap());
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        let before = now();
        peerstore
            .observe_push_head("peer", "doc", "collection")
            .await
            .unwrap();
        let first = info(&peerstore).await;
        assert!(first.next_retry_unix > before && first.next_retry_unix <= now() + 1);
        assert_eq!(first.num_retries, 1);

        peerstore
            .observe_push_head("peer", "", "collection")
            .await
            .unwrap();
        assert_eq!(
            info(&peerstore).await.next_retry_unix,
            first.next_retry_unix
        );
        let before = now();
        peerstore
            .reschedule_retry_peer("peer", None, None)
            .await
            .unwrap();
        let second = info(&peerstore).await;
        assert!(second.next_retry_unix >= before + 300 && second.next_retry_unix <= now() + 600);
        drop(peerstore);
        store.close().await.unwrap();
        drop(store);

        let reopened = Arc::new(RegolithStore::open(dir.path()).unwrap());
        let peerstore = Peerstore::new(reopened.clone())
            .with_retry_schedule(RetrySchedule::new(vec![1]).unwrap());
        assert_eq!(
            info(&peerstore).await.next_retry_unix,
            second.next_retry_unix
        );
        assert_eq!(
            peerstore.get_retry_documents("peer").await.unwrap().len(),
            2
        );
        let before = now();
        peerstore
            .reschedule_retry_peer("peer", None, None)
            .await
            .unwrap();
        let third = info(&peerstore).await;
        assert!(third.next_retry_unix > before && third.next_retry_unix <= now() + 1);
        assert_eq!(third.num_retries, 3);
        drop(peerstore);
        reopened.close().await.unwrap();
    })
    .unwrap()
}

#[test]
fn acknowledged_heads_follow_markers_and_replicator_lifetime() {
    workers::block_on(async {
        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        assert_eq!(
            peerstore
                .acknowledged_heads("peer", "doc", false)
                .await
                .unwrap(),
            None
        );

        // A marker completes only at the generation it was registered with.
        let generation = peerstore
            .observe_push_head_with_generation("peer", "doc", "collection")
            .await
            .unwrap()
            .unwrap();
        peerstore
            .complete_retry_scope(
                "peer",
                "doc",
                "collection",
                false,
                generation,
                &["b".into(), "a".into()],
            )
            .await
            .unwrap();
        assert_eq!(
            peerstore
                .acknowledged_heads("peer", "doc", false)
                .await
                .unwrap(),
            Some(vec!["a".to_string(), "b".to_string()])
        );

        // A newer push hides the old acknowledgement until it completes.
        let generation = peerstore
            .observe_push_head_with_generation("peer", "doc", "collection")
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            peerstore
                .acknowledged_heads("peer", "doc", false)
                .await
                .unwrap(),
            None
        );

        // A scope completed without delivery (filtered out or deleted) clears it.
        peerstore
            .complete_retry_scope("peer", "doc", "collection", false, generation, &[])
            .await
            .unwrap();
        assert_eq!(
            peerstore
                .acknowledged_heads("peer", "doc", false)
                .await
                .unwrap(),
            None
        );

        let generation = peerstore
            .observe_push_head_with_generation("peer", "", "collection")
            .await
            .unwrap()
            .unwrap();
        peerstore
            .complete_retry_scope("peer", "", "collection", true, generation, &["c".into()])
            .await
            .unwrap();
        peerstore.delete_replicator("peer").await.unwrap();
        assert_eq!(
            peerstore
                .acknowledged_heads("peer", "collection", true)
                .await
                .unwrap(),
            None
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.replicator.empty_ack")]
fn empty_acknowledgments_leave_heads_and_schedule_untouched() {
    workers::block_on(async {
        use storage::corekv::Key;
        use storage::keys::peerstore::{ReplicatorAckedHeadsKey, ReplicatorRetryIDKey};
        use storage::stores::{ScopeOutcome::*, ScopeRecord};

        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()));
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        let schedule_key = ReplicatorRetryIDKey::new("peer").bytes();
        let mut elapsed = RetryInfo::new_initial();
        elapsed.num_retries = 3;
        elapsed.next_retry_unix = 1;
        let before = elapsed.to_bytes().unwrap();
        let mut txn = peerstore.new_txn(false).await.unwrap();
        txn.set(&schedule_key, &before).await.unwrap();
        txn.commit().await.unwrap();

        let assert_no_empty_heads = || async {
            let txn = peerstore.new_txn(true).await.unwrap();
            for is_collection in [false, true] {
                let key = ReplicatorAckedHeadsKey::new("peer", "", is_collection);
                assert!(!txn.has(&key.bytes()).await.unwrap());
            }
        };
        let heads = ["head".to_owned()];
        let complete = |doc: &str, collection: &str, is_collection, expected_generation| {
            ScopeRecord::Complete {
                doc_id: doc.to_owned(),
                collection_id: collection.to_owned(),
                is_collection,
                expected_generation,
                acked_heads: heads.to_vec(),
            }
        };
        for is_collection in [false, true] {
            assert!(!peerstore
                .complete_retry_scope("peer", "", "", is_collection, 1, &heads)
                .await
                .unwrap());
            assert!(!peerstore
                .record_acknowledged_heads("peer", "", "", is_collection, &heads)
                .await
                .unwrap());
            let run = peerstore
                .record_scopes(
                    "peer",
                    &[
                        complete("", "", is_collection, None),
                        complete("", "", is_collection, Some(1)),
                    ],
                )
                .await;
            assert!(run.shared_error.is_none());
            assert!(matches!(
                run.outcomes.as_slice(),
                [Ok(Completed(false)), Ok(Completed(false))]
            ));
            assert_no_empty_heads().await;
            assert_eq!(
                peerstore.get_retry_info("peer").await.unwrap().as_deref(),
                Some(before.as_slice())
            );
        }

        let records = [
            complete("", "", false, None),
            complete("doc", "", false, None),
            complete("", "", true, Some(1)),
            ScopeRecord::Observe {
                doc_id: String::new(),
                collection_id: String::new(),
            },
            complete("", "collection", true, None),
        ];
        let run = peerstore.record_scopes("peer", &records).await;
        assert!(run.shared_error.is_none());
        assert!(matches!(
            run.outcomes.as_slice(),
            [
                Ok(Completed(false)),
                Ok(Completed(true)),
                Ok(Completed(false)),
                Ok(Observed(None)),
                Ok(Completed(true))
            ]
        ));
        assert_no_empty_heads().await;
        for (scope, is_collection) in [("doc", false), ("collection", true)] {
            assert_eq!(
                peerstore
                    .acknowledged_heads("peer", scope, is_collection)
                    .await
                    .unwrap()
                    .as_deref(),
                Some(heads.as_slice())
            );
        }

        // Only real completions need to read the schedule, even on isolated retry.
        let mut txn = peerstore.new_txn(false).await.unwrap();
        txn.set(&schedule_key, b"not a retry schedule")
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let run = peerstore.record_scopes("peer", &records).await;
        assert!(run.shared_error.is_some());
        assert!(matches!(
            run.outcomes.as_slice(),
            [
                Ok(Completed(false)),
                Err(_),
                Ok(Completed(false)),
                Ok(Observed(None)),
                Err(_)
            ]
        ));
        assert_no_empty_heads().await;
    })
    .unwrap()
}

#[test]
fn a_backward_clock_step_cannot_hold_a_ladder_deadline_past_its_longest_rung() {
    workers::block_on(async {
        use storage::corekv::Key;
        use storage::keys::peerstore::ReplicatorRetryIDKey;

        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()))
            .with_retry_schedule(RetrySchedule::new(vec![10, 600]).unwrap());
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        peerstore
            .observe_push_head("peer", "doc", "collection")
            .await
            .unwrap();
        let swept = |info: RetryInfo| {
            let peerstore = &peerstore;
            async move {
                let mut txn = peerstore.new_txn(false).await.unwrap();
                txn.set(
                    &ReplicatorRetryIDKey::new("peer").bytes(),
                    &info.to_bytes().unwrap(),
                )
                .await
                .unwrap();
                txn.commit().await.unwrap();
                peerstore.get_retry_documents("peer").await.unwrap()[0]
                    .retry_info
                    .clone()
            }
        };

        // Charged its last rung, then the wall clock stepped back a day.
        let mut stepped = info(&peerstore).await;
        stepped.num_retries = 2;
        stepped.next_retry_unix = now() + 86_400 + 600;
        let read = swept(stepped.clone()).await;
        assert!(
            read.is_due(),
            "a deadline a day past the longest rung held the peer"
        );
        assert_eq!(read.num_retries, 2);

        stepped.next_retry_unix = now() + 600;
        assert_eq!(
            swept(stepped.clone()).await.next_retry_unix,
            stepped.next_retry_unix
        );

        let mut hinted = stepped;
        hinted.deferred_at_unix = now();
        hinted.not_before_unix = now() + 86_400;
        hinted.next_retry_unix = hinted.not_before_unix;
        let read = swept(hinted.clone()).await;
        assert_eq!(read.next_retry_unix, hinted.next_retry_unix);
        assert!(!read.is_backpressure_elapsed());
    })
    .unwrap()
}

#[test]
fn an_acknowledged_completion_restarts_the_peer_clock_and_an_empty_one_keeps_it() {
    workers::block_on(async {
        let peerstore = Peerstore::new(Arc::new(RegolithStore::in_memory().unwrap()))
            .with_retry_schedule(RetrySchedule::new(vec![10, 600]).unwrap());
        peerstore
            .create_replicator("peer", b"replicator")
            .await
            .unwrap();
        for doc in ["filtered", "delivered", "due", "owed"] {
            peerstore
                .observe_push_head("peer", doc, "collection")
                .await
                .unwrap();
        }
        let generation = |markers: &[storage::stores::PushRetryMarker], doc: &str| {
            markers
                .iter()
                .find(|marker| marker.doc_id == doc)
                .unwrap()
                .generation
        };
        let markers = peerstore.get_retry_documents("peer").await.unwrap();
        peerstore
            .reschedule_retry_peer("peer", None, None)
            .await
            .unwrap();
        let escalated = info(&peerstore).await;
        assert!(escalated.next_retry_unix >= now() + 300);

        let filtered = generation(&markers, "filtered");
        assert!(peerstore
            .complete_retry_scope("peer", "filtered", "collection", false, filtered, &[])
            .await
            .unwrap());
        let kept = info(&peerstore).await;
        assert_eq!(
            (kept.num_retries, kept.next_retry_unix),
            (escalated.num_retries, escalated.next_retry_unix),
            "a completion that delivered nothing restarted the clock"
        );

        let delivered = generation(&markers, "delivered");
        assert!(peerstore
            .complete_retry_scope(
                "peer",
                "delivered",
                "collection",
                false,
                delivered,
                &["head".into()],
            )
            .await
            .unwrap());
        let restarted = info(&peerstore).await;
        assert_eq!(restarted.num_retries, 1);
        assert!(
            restarted.next_retry_unix <= now() + 10,
            "an acknowledged delivery left the escalated deadline"
        );

        peerstore.activate_retry_peer("peer").await.unwrap();
        let due = generation(&markers, "due");
        assert!(peerstore
            .complete_retry_scope("peer", "due", "collection", false, due, &["head".into()])
            .await
            .unwrap());
        assert!(
            info(&peerstore).await.is_due(),
            "a delivery pushed a due peer back"
        );
        assert_eq!(
            peerstore.get_retry_documents("peer").await.unwrap().len(),
            1
        );
    })
    .unwrap()
}
