use db::merge::push_docs_common::load_latest_composite_head_cids;
use db::merge::push_docs_replay::*;
use p2p::message::PushLogReply;
use p2p::transport::PeerId;
use query::mutator::DocMutator;
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;

async fn register_replay_failure(
    peerstore: &storage::stores::Peerstore,
    peer: &PeerId,
    incarnation: u64,
    doc_id: &str,
    collection_id: &str,
) -> OwnedReplayDocumentFailure {
    let generation = peerstore
        .observe_push_head_for_incarnation(peer.as_str(), doc_id, collection_id, incarnation)
        .await
        .unwrap()
        .generation()
        .expect("the replay registers its marker");
    OwnedReplayDocumentFailure {
        doc_id: doc_id.to_owned(),
        collection_id: collection_id.to_owned(),
        marker_generation: generation,
    }
}

#[test]
fn replay_push_gate_caps_concurrent_sends() {
    workers::block_on(async {
        let gate = Arc::new(ReplayPushGate::new(
            ReplayPushConfig {
                max_concurrent_document_tasks: 8,
                max_concurrent_outbound_pushes: 2,
                per_peer_rate_limit_burst: 100,
                per_peer_rate_limit_rate: 100.0,
                send_timeout: Duration::from_secs(1),
                ..Default::default()
            },
            p2p::network::Network::on(edge::testing::edge()),
        ));
        let current = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));
        let peer = PeerId::new("peer-1".to_string());

        let mut handles = Vec::new();
        for _ in 0..8 {
            let gate = gate.clone();
            let current = current.clone();
            let max_seen = max_seen.clone();
            let peer = peer.clone();
            handles.push(
                workers::spawn(
                    Some(crate::common::worker_io::pool()),
                    "test",
                    move || async move {
                        gate.send_pushlog(&peer, async move {
                            let active = current.fetch_add(1, Ordering::SeqCst) + 1;
                            record_max(&max_seen, active);
                            workers::delay(Duration::from_millis(50))
                                .unwrap()
                                .await
                                .unwrap();
                            current.fetch_sub(1, Ordering::SeqCst);
                            Ok(PushLogReply::success("message"))
                        })
                        .await
                        .unwrap();
                    },
                )
                .unwrap(),
            );
        }

        for handle in handles {
            handle.await.unwrap();
        }

        assert_eq!(max_seen.load(Ordering::SeqCst), 2);
    })
    .unwrap()
}

#[test]
fn replay_push_gate_paces_after_peer_burst() {
    workers::block_on(async {
        let gate = ReplayPushGate::new(
            ReplayPushConfig {
                max_concurrent_document_tasks: 1,
                max_concurrent_outbound_pushes: 1,
                per_peer_rate_limit_burst: 1,
                per_peer_rate_limit_rate: 10.0,
                send_timeout: Duration::from_secs(1),
                ..Default::default()
            },
            p2p::network::Network::on(edge::testing::edge()),
        );
        let peer = PeerId::new("peer-1".to_string());

        let start = Instant::now();
        for _ in 0..3 {
            gate.send_pushlog(&peer, async { Ok(PushLogReply::success("message")) })
                .await
                .unwrap();
        }

        assert!(start.elapsed() >= Duration::from_millis(150));
    })
    .unwrap()
}

fn record_max(max_seen: &AtomicUsize, value: usize) {
    let mut observed = max_seen.load(Ordering::SeqCst);
    while value > observed {
        match max_seen.compare_exchange(observed, value, Ordering::SeqCst, Ordering::SeqCst) {
            Ok(_) => return,
            Err(current) => observed = current,
        }
    }
}

#[test]
fn replay_hint_defers_following_sends_without_polling_transport() {
    workers::block_on(async {
        let gate = ReplayPushGate::new(
            ReplayPushConfig::default(),
            p2p::network::Network::on(edge::testing::edge()),
        );
        let peer = PeerId::new("limited".into());
        let mut reply = PushLogReply::error("message", p2p::error::RATE_LIMITED_MESSAGE);
        reply.retry_after_ms = Some(45_000);
        gate.send_pushlog(&peer, async { Ok(reply) }).await.unwrap();
        let result = gate
            .send_pushlog(&peer, async { panic!("must defer to durable owner") })
            .await;
        let Err(db::Error::ReplayPush(ReplayPushSendError::Backpressure { retry_after })) = result
        else {
            panic!("expected backpressure, got {result:?}");
        };
        assert!(retry_after > Duration::from_secs(44));
        gate.send_pushlog(&PeerId::new("healthy".into()), async {
            Ok(PushLogReply::success("ok"))
        })
        .await
        .unwrap();
    })
    .unwrap()
}

#[test]
fn replay_hint_is_durable_while_another_send_is_still_pending() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store);
        let peer = PeerId::new("peer".into());
        peerstore
            .create_replicator(peer.as_str(), b"replicator")
            .await
            .unwrap();
        for doc in ["slow", "limited"] {
            peerstore
                .observe_push_head(peer.as_str(), doc, "collection")
                .await
                .unwrap();
        }
        let gate = Arc::new(ReplayPushGate::new(
            ReplayPushConfig::default(),
            p2p::network::Network::on(edge::testing::edge()),
        ));
        let (started, ready) = regolith::sync::bounded(1);
        let (release, wait) = regolith::sync::bounded(1);
        let slow_gate = gate.clone();
        let slow_peer = peer.clone();
        let slow = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                slow_gate
                    .send_pushlog(&slow_peer, async {
                        started.try_send(()).ok().unwrap();
                        wait.recv_async().await.unwrap();
                        Ok(PushLogReply::success("slow"))
                    })
                    .await
                    .unwrap();
            },
        )
        .unwrap();
        ready.recv_async().await.unwrap();
        let mut reply = PushLogReply::error("limited", p2p::error::RATE_LIMITED_MESSAGE);
        reply.retry_after_ms = Some(45_000);
        let reply = gate.send_pushlog(&peer, async { Ok(reply) }).await.unwrap();
        persist_retry_after(&peerstore, &peer, &reply)
            .await
            .unwrap();
        assert!(!slow.is_finished());
        assert!(
            remaining_retry_after(&peerstore, &peer)
                .await
                .unwrap()
                .unwrap()
                > Duration::from_secs(44)
        );
        assert_eq!(
            peerstore
                .get_retry_documents(peer.as_str())
                .await
                .unwrap()
                .len(),
            2
        );
        release.try_send(()).ok().unwrap();
        slow.await.unwrap();
    })
    .unwrap()
}

#[test]
fn durable_hint_arriving_while_waiting_for_send_permit_prevents_dispatch() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let peerstore = Arc::new(storage::stores::Peerstore::new(store));
        let peer = PeerId::new("peer".into());
        peerstore
            .create_replicator(peer.as_str(), b"replicator")
            .await
            .unwrap();
        peerstore
            .observe_push_head(peer.as_str(), "doc", "collection")
            .await
            .unwrap();
        let gate = Arc::new(ReplayPushGate::new(
            ReplayPushConfig {
                max_concurrent_outbound_pushes: 1,
                ..Default::default()
            },
            p2p::network::Network::on(edge::testing::edge()),
        ));
        let (started, ready) = regolith::sync::bounded(1);
        let (release, wait) = regolith::sync::bounded(1);
        let first_gate = gate.clone();
        let first_peer = peer.clone();
        let first = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                first_gate
                    .send_pushlog(&first_peer, async {
                        started.try_send(()).ok().unwrap();
                        wait.recv_async().await.unwrap();
                        Ok(PushLogReply::success("first"))
                    })
                    .await
                    .unwrap();
            },
        )
        .unwrap();
        ready.recv_async().await.unwrap();
        let waiting_gate = gate.clone();
        let waiting_store = peerstore.clone();
        let waiting_peer = peer.clone();
        let (entered, entered_rx) = regolith::sync::bounded(1);
        let waiting = workers::spawn(
            Some(crate::common::worker_io::pool()),
            "test",
            move || async move {
                let attempt = waiting_gate.send_pushlog_with_admission(
                    &waiting_peer,
                    check_retry_admission(&waiting_store, &waiting_peer),
                    async { panic!("hint installed while queued must prevent transport dispatch") },
                );
                let mut attempt = std::pin::pin!(attempt);
                assert!(futures::poll!(&mut attempt).is_pending());
                entered.try_send(()).ok().unwrap();
                attempt.await
            },
        )
        .unwrap();
        entered_rx.recv_async().await.unwrap();
        let mut reply = PushLogReply::error("limited", p2p::error::RATE_LIMITED_MESSAGE);
        reply.retry_after_ms = Some(45_000);
        persist_retry_after(&peerstore, &peer, &reply)
            .await
            .unwrap();
        release.try_send(()).ok().unwrap();
        first.await.unwrap();
        assert!(matches!(
            waiting.await.unwrap(),
            Err(db::Error::ReplayPush(
                ReplayPushSendError::Backpressure { .. }
            ))
        ));
    })
    .unwrap()
}

#[test]
fn unfinished_replay_uses_configured_schedule_and_marks_replicator_inactive() {
    workers::block_on(async {
        use storage::RegolithStore;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store.clone())
            .with_retry_schedule(storage::stores::RetrySchedule::new(vec![3600]).unwrap());
        let peer = PeerId::new("peer-durable".to_string());
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec!["collection".to_string()],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();

        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap();
        let before = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        let incarnation = incarnation.unwrap();
        let failure =
            register_replay_failure(&peerstore, &peer, incarnation, "doc-1", "collection").await;
        persist_owned_replay_failures(&peerstore, &peer, incarnation, &[failure])
            .await
            .unwrap();

        assert_eq!(
            peerstore
                .get_replicator_incarnation(peer.as_str())
                .await
                .unwrap(),
            Some(incarnation),
            "deferring a replay must preserve the install incarnation"
        );
        let retries = peerstore.get_retry_documents(peer.as_str()).await.unwrap();
        assert_eq!(retries.len(), 1);
        assert_eq!(retries[0].doc_id, "doc-1");
        assert_eq!(retries[0].scope, storage::stores::RetryScope::Document);
        assert!(!retries[0].is_collection_commit());
        assert!(!retries[0].retry_info.is_due());
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs();
        assert!(retries[0].retry_info.next_retry_unix >= before + 1800);
        assert!(retries[0].retry_info.next_retry_unix <= now + 3600);
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let saved = p2p::ReplicatorInfo::from_bytes(&saved).unwrap();
        assert_eq!(saved.status, p2p::ReplicatorStatus::Inactive);
    })
    .unwrap()
}

#[test]
fn a_stale_replay_failure_does_not_refresh_a_reconfigured_peers_marker() {
    workers::block_on(async {
        let peerstore =
            storage::stores::Peerstore::new(Arc::new(storage::RegolithStore::in_memory().unwrap()));
        let peer = PeerId::new("peer-replay-reconfigured".to_owned());
        let old = p2p::ReplicatorInfo::from_raw(peer.to_string(), vec!["old".into()], Vec::new());
        peerstore
            .create_replicator(peer.as_str(), &old.to_bytes().unwrap())
            .await
            .unwrap();
        let old_incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let replay_generation = peerstore
            .observe_push_head_for_incarnation(peer.as_str(), "old-doc", "old", old_incarnation)
            .await
            .unwrap()
            .generation()
            .expect("the replay registers its marker");

        let replacement =
            p2p::ReplicatorInfo::from_raw(peer.to_string(), vec!["new".into()], Vec::new());
        peerstore
            .create_replicator(peer.as_str(), &replacement.to_bytes().unwrap())
            .await
            .unwrap();
        let replacement_incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_ne!(replacement_incarnation, old_incarnation);
        assert_eq!(
            peerstore.get_retry_documents(peer.as_str()).await.unwrap()[0].generation,
            replay_generation,
            "the old replay marker is still present before its failure is recorded"
        );

        persist_owned_replay_failures(
            &peerstore,
            &peer,
            old_incarnation,
            &[OwnedReplayDocumentFailure {
                doc_id: "old-doc".into(),
                collection_id: "old".into(),
                marker_generation: replay_generation,
            }],
        )
        .await
        .unwrap();

        assert_eq!(
            peerstore.get_retry_documents(peer.as_str()).await.unwrap()[0].generation,
            replay_generation,
            "the replaced install's failure must not refresh the old marker"
        );
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            p2p::ReplicatorInfo::from_bytes(&saved).unwrap().status,
            p2p::ReplicatorStatus::Active
        );
    })
    .unwrap()
}

#[test]
fn a_live_acknowledgement_is_not_recreated_by_a_stale_replay() {
    workers::block_on(async {
        let peerstore =
            storage::stores::Peerstore::new(Arc::new(storage::RegolithStore::in_memory().unwrap()));
        let peer = PeerId::new("peer-live-ack".to_owned());
        let info =
            p2p::ReplicatorInfo::from_raw(peer.to_string(), vec!["notes".into()], Vec::new());
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();

        let replay = peerstore
            .observe_push_head_for_incarnation(peer.as_str(), "doc", "notes", incarnation)
            .await
            .unwrap();
        let replay_generation = replay.generation().expect("replay registered");
        let live_generation = peerstore
            .observe_push_head_with_generation(peer.as_str(), "doc", "notes")
            .await
            .unwrap()
            .expect("live head registered");
        let live_heads = vec!["bafy-live-head".to_owned()];
        assert!(
            peerstore
                .complete_retry_scope(
                    peer.as_str(),
                    "doc",
                    "notes",
                    false,
                    live_generation,
                    &live_heads,
                )
                .await
                .unwrap(),
            "the live push completes its own marker"
        );

        persist_owned_replay_failures(
            &peerstore,
            &peer,
            incarnation,
            &[OwnedReplayDocumentFailure {
                doc_id: "doc".into(),
                collection_id: "notes".into(),
                marker_generation: replay_generation,
            }],
        )
        .await
        .unwrap();

        assert!(
            peerstore
                .get_retry_documents(peer.as_str())
                .await
                .unwrap()
                .is_empty(),
            "the acknowledged live push must not be deferred again"
        );
        assert_eq!(
            peerstore
                .acknowledged_heads(peer.as_str(), "doc", false)
                .await
                .unwrap(),
            Some(live_heads),
            "the stale replay keeps the live push's acknowledgement"
        );
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            p2p::ReplicatorInfo::from_bytes(&saved).unwrap().status,
            p2p::ReplicatorStatus::Active
        );
    })
    .unwrap()
}

#[mantra_macros::req_test("defra.net.push.replay_overlap_ack")]
#[test]
fn a_live_write_overlapping_initial_replay_is_not_deferred_after_ack() {
    workers::block_on(async {
        const COLLECTION: &str = "OverlapNote";
        const SDL: &str = "type OverlapNote { body: String }";
        const DOCUMENTS: usize = 3;

        let db = Arc::new(
            db::DB::from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap())).unwrap(),
        );
        db.set_network(edge::testing::edge());
        db.add_collection(&defra_core::RequestContext::ambient(), SDL)
            .await
            .unwrap();

        let schema = db.get_collection(COLLECTION).unwrap().unwrap().schema_arc();
        let collection_id = schema.collection_id.clone();
        let mutator = db::AutoCommitMutator::new(db.clone());
        let mut documents = Vec::new();
        for index in 0..DOCUMENTS {
            let mut doc = document::Document::new(schema.clone());
            doc.set("body", format!("before-{index}")).unwrap();
            let created = query::mutator::DocMutator::create(&mutator, COLLECTION, doc)
                .await
                .unwrap();
            documents.push(created.doc_id.to_string());
        }

        let peer = PeerId::new("peer-replay-live-race".to_owned());
        let peerstore = Arc::new(db.peerstore());
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec![collection_id.clone()],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();

        let live_write_done = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let delivered_heads = Arc::new(kovan::Atom::new(Vec::<String>::new()));
        let overlap = {
            let db = db.clone();
            let peerstore = peerstore.clone();
            let peer = peer.clone();
            let live_write_done = live_write_done.clone();
            let delivered_heads = delivered_heads.clone();
            let collection_id = collection_id.clone();
            let documents = documents.clone();
            Arc::new(move |currently_sending: String| {
                let db = db.clone();
                let peerstore = peerstore.clone();
                let peer = peer.clone();
                let live_write_done = live_write_done.clone();
                let delivered_heads = delivered_heads.clone();
                let collection_id = collection_id.clone();
                let documents = documents.clone();
                Box::pin(async move {
                    if live_write_done.swap(true, Ordering::SeqCst) {
                        return;
                    }

                    // Update every document after the one already on the wire.
                    // Their replay markers have not been registered yet, so the
                    // replay must take its snapshot after registering each marker
                    // instead of using the replay-wide snapshot.
                    for doc_id in documents.iter().filter(|doc_id| **doc_id != currently_sending) {
                        let mut doc = db::AutoCommitMutator::new(db.clone())
                            .get_for_update(
                                COLLECTION,
                                &document::DocID::from_string(doc_id).unwrap(),
                            )
                            .await
                            .unwrap()
                            .unwrap();
                        doc.set("body", "after").unwrap();
                        db::AutoCommitMutator::new(db.clone())
                            .update(
                                COLLECTION,
                                doc,
                                rapidhash::RapidHashSet::from_iter(["body".to_string()]),
                            )
                            .await
                            .unwrap();

                        let txn = db.new_txn(true).await.unwrap();
                        let systemstore = txn.systemstore().unwrap();
                        let doc_short_id = db::docid::map::get_doc_ref(&systemstore, doc_id)
                            .await
                            .unwrap()
                            .unwrap()
                            .doc_short_id;
                        let mut heads = load_latest_composite_head_cids(
                            &txn.headstore().unwrap(),
                            &txn.blockstore().unwrap(),
                            doc_short_id,
                        )
                        .await;
                        heads.sort_unstable();
                        let acknowledged = heads.iter().map(ToString::to_string).collect::<Vec<_>>();
                        let live_generation = peerstore
                            .observe_push_head_with_generation(
                                peer.as_str(),
                                doc_id,
                                &collection_id,
                            )
                            .await
                            .unwrap()
                            .expect("the live write registers its marker");
                        peerstore
                            .complete_retry_scope(
                                peer.as_str(),
                                doc_id,
                                &collection_id,
                                false,
                                live_generation,
                                &acknowledged,
                            )
                            .await
                            .unwrap();
                        delivered_heads.rcu(|all| {
                            let mut all = all.clone();
                            all.extend(acknowledged.iter().cloned());
                            all
                        });
                    }
                }) as futures::future::BoxFuture<'static, ()>
            })
        };
        let (sent, received) = regolith::sync::bounded(64);
        let transport = ConnectedPeerTransport::new("local", peer.as_str())
            .with_replies(true, sent)
            .with_reply_hook(overlap);
        let started = Instant::now();

        db::merge::push_existing_docs_with_config(
            &transport,
            &db,
            None,
            &peer,
            &[COLLECTION.to_owned()],
            &info,
            db::merge::PushExistingDocsSeOptions::default(),
            ReplayPushConfig {
                install_incarnation: Some(incarnation),
                max_concurrent_document_tasks: 1,
                max_concurrent_outbound_pushes: 1,
                ..Default::default()
            },
            &p2p::EqOnlyFilterMatcher,
            &p2p::sync::HeadHintCarAuthority::default(),
        )
        .await
        .unwrap();

        assert!(live_write_done.load(Ordering::SeqCst));
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "the replay must not leave the acknowledged write parked on the default retry"
        );
        assert!(
            peerstore
                .get_retry_documents(peer.as_str())
                .await
                .unwrap()
                .is_empty(),
            "the stale replay must not recreate the marker the live ack cleared"
        );

        let delivered_heads = delivered_heads.load_clone();
        assert!(!delivered_heads.is_empty());
        let mut sent_cids = Vec::new();
        while let Some(request) = received.try_recv() {
            sent_cids.push(cid::Cid::try_from(request.cid.as_ref()).unwrap().to_string());
        }
        for head in delivered_heads {
            assert!(
                sent_cids.contains(&head),
                "the replay used its stale snapshot and did not deliver acknowledged head {head}; sent={sent_cids:?}"
            );
        }
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            p2p::ReplicatorInfo::from_bytes(&saved).unwrap().status,
            p2p::ReplicatorStatus::Active
        );
    })
    .unwrap()
}

/// A document the receiver refuses as unsigned is counted on the authority
/// the replay senders hold, when it is replayed to a new replicator and
/// again when its retry is sent.
#[test]
fn a_replayed_and_a_retried_head_refused_as_unsigned_are_counted() {
    workers::block_on(async {
        const COLLECTION: &str = "RefusedNote";
        let db = Arc::new(
            db::DB::from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap())).unwrap(),
        );
        db.set_network(edge::testing::edge());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type RefusedNote { body: String }",
        )
        .await
        .unwrap();
        let schema = db.get_collection(COLLECTION).unwrap().unwrap().schema_arc();
        let collection_id = schema.collection_id.clone();
        let mut doc = document::Document::new(schema);
        doc.set("body", "unsigned".to_owned()).unwrap();
        let doc_id = DocMutator::create(&db::AutoCommitMutator::new(db.clone()), COLLECTION, doc)
            .await
            .unwrap()
            .doc_id
            .to_string();

        let peer = PeerId::new("peer-refusing-unsigned".to_owned());
        let peerstore = db.peerstore();
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec![collection_id.clone()],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();

        let refusing: ReplyScript = Arc::new(|_| {
            Box::pin(async {
                Some(Ok(PushLogReply::error(
                    "refused",
                    defra_core::merge::MergeOutcome::UNSIGNED_UNDER_POLICY,
                )))
            })
        });
        let (sent, _received) = regolith::sync::bounded(64);
        let transport = ConnectedPeerTransport::new("local", peer.as_str())
            .with_replies(true, sent)
            .with_reply_script(refusing);
        let authority = p2p::sync::HeadHintCarAuthority::default();

        let _ = db::merge::push_existing_docs_with_config(
            &transport,
            &db,
            None,
            &peer,
            &[COLLECTION.to_owned()],
            &info,
            db::merge::PushExistingDocsSeOptions::default(),
            ReplayPushConfig {
                install_incarnation: Some(incarnation),
                ..Default::default()
            },
            &p2p::EqOnlyFilterMatcher,
            &authority,
        )
        .await;
        assert_eq!(
            authority.replays_refused_unsigned(),
            1,
            "the replayed head was refused as unsigned"
        );

        let marker = peerstore
            .get_retry_documents(peer.as_str())
            .await
            .unwrap()
            .into_iter()
            .find(|marker| marker.doc_id == doc_id)
            .expect("the refused document is owed a retry");
        let retried = db::merge::retry_doc(
            &transport,
            &db,
            None,
            &peer,
            &doc_id,
            &collection_id,
            marker.generation,
            &info,
            &p2p::EqOnlyFilterMatcher,
            &authority,
        )
        .await;
        assert!(retried.is_err(), "the retry is refused too: {retried:?}");
        assert_eq!(authority.replays_refused_unsigned(), 2);
    })
    .unwrap()
}

/// A protected head is withheld from a replicator that cannot read it on both
/// initial replay and retry, counted apart from an unsigned refusal, leaves no
/// retry marker behind, and is sent once the peer becomes a reader.
#[test]
fn a_protected_head_is_withheld_from_a_non_reader_and_sent_after_admission() {
    use p2p::access::{
        BlockAcpMeta, BlockClass, BlockClassifier, BlockReadGate, LateBoundServeAcp, ServeAcp,
    };
    use p2p::PeerIdentityResolver;

    struct ProtectedClassifier;

    #[async_trait::async_trait]
    impl BlockClassifier for ProtectedClassifier {
        async fn classify(&self, _cid: &cid::Cid, _data: &[u8]) -> BlockClass {
            BlockClass::Data(BlockAcpMeta {
                collection_id: "collection".to_string(),
                is_branchable: false,
                policy: Some(("policy".to_string(), "notes".to_string())),
                doc_ids: vec!["doc".to_string()],
            })
        }
    }

    struct FixedResolver(identity::Did);

    #[async_trait::async_trait]
    impl PeerIdentityResolver for FixedResolver {
        async fn resolve(&self, _peer_id: &PeerId) -> Option<identity::Did> {
            Some(self.0.clone())
        }
    }

    struct ToggleGate(std::sync::atomic::AtomicBool);

    #[async_trait::async_trait]
    impl BlockReadGate for ToggleGate {
        async fn may_read(&self, _identity: &acp::Identity, _meta: &BlockAcpMeta) -> bool {
            self.0.load(Ordering::Relaxed)
        }
    }

    workers::block_on(async {
        const COLLECTION: &str = "ProtectedNote";
        let db = Arc::new(
            db::DB::from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap())).unwrap(),
        );
        db.set_network(edge::testing::edge());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type ProtectedNote { body: String }",
        )
        .await
        .unwrap();
        let schema = db.get_collection(COLLECTION).unwrap().unwrap().schema_arc();
        let collection_id = schema.collection_id.clone();
        let mut doc = document::Document::new(schema);
        doc.set("body", "private".to_owned()).unwrap();
        let doc_id = DocMutator::create(&db::AutoCommitMutator::new(db.clone()), COLLECTION, doc)
            .await
            .unwrap()
            .doc_id
            .to_string();

        let peer = PeerId::new("peer-protected-reader".to_owned());
        let peerstore = db.peerstore();
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec![collection_id.clone()],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let gate = Arc::new(ToggleGate(std::sync::atomic::AtomicBool::new(false)));
        let serve_acp = Arc::new(LateBoundServeAcp::new());
        serve_acp.set(ServeAcp {
            resolver: Arc::new(FixedResolver(
                identity::Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK")
                    .unwrap(),
            )),
            gate: gate.clone(),
        });
        let authority = p2p::sync::HeadHintCarAuthority::with_read_gate(
            serve_acp,
            Arc::new(ProtectedClassifier),
        );
        let (sent, received) = regolith::sync::bounded(64);
        let transport =
            ConnectedPeerTransport::new("local", peer.as_str()).with_replies(true, sent);

        db::merge::push_existing_docs_with_config(
            &transport,
            &db,
            None,
            &peer,
            &[COLLECTION.to_owned()],
            &info,
            db::merge::PushExistingDocsSeOptions::default(),
            ReplayPushConfig {
                install_incarnation: Some(incarnation),
                ..Default::default()
            },
            &p2p::EqOnlyFilterMatcher,
            &authority,
        )
        .await
        .unwrap();
        assert!(
            received.try_recv().is_none(),
            "the replay sent the protected head"
        );
        assert_eq!(authority.replays_withheld(), 1);
        assert_eq!(authority.replays_refused_unsigned(), 0);
        assert!(peerstore
            .get_retry_documents(peer.as_str())
            .await
            .unwrap()
            .is_empty());

        let generation = peerstore
            .observe_push_head_for_incarnation(peer.as_str(), &doc_id, &collection_id, incarnation)
            .await
            .unwrap()
            .generation()
            .expect("the retry marker is registered");
        db::merge::retry_doc(
            &transport,
            &db,
            None,
            &peer,
            &doc_id,
            &collection_id,
            generation,
            &info,
            &p2p::EqOnlyFilterMatcher,
            &authority,
        )
        .await
        .unwrap();
        assert!(
            received.try_recv().is_none(),
            "the retry sent the protected head"
        );
        assert_eq!(authority.replays_withheld(), 2);
        assert!(peerstore
            .get_retry_documents(peer.as_str())
            .await
            .unwrap()
            .is_empty());

        gate.0.store(true, Ordering::Relaxed);
        db::merge::push_existing_docs_with_config(
            &transport,
            &db,
            None,
            &peer,
            &[COLLECTION.to_owned()],
            &info,
            db::merge::PushExistingDocsSeOptions::default(),
            ReplayPushConfig {
                install_incarnation: Some(incarnation),
                ..Default::default()
            },
            &p2p::EqOnlyFilterMatcher,
            &authority,
        )
        .await
        .unwrap();
        assert!(
            received.try_recv().is_some(),
            "the admitted head was not sent"
        );
        assert_eq!(authority.replays_withheld(), 2);
    })
    .unwrap();
}

/// A live push can commit a newer marker for one failed document between this
/// replay's generation allocation and its transaction. That leaves the install
/// current: the replay must still record the documents after it and mark the
/// peer inactive (`ReplicatorIncarnation.tla` INV_FailuresRecorded).
#[test]
fn a_newer_marker_on_one_failed_document_does_not_stop_the_rest() {
    workers::block_on(async {
        use storage::corekv::{Key as _, Store as _, Writer as _};

        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store.clone());
        let peer = PeerId::new("peer-live".to_owned());
        let info =
            p2p::ReplicatorInfo::from_raw(peer.to_string(), vec!["notes".into()], Vec::new());
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let mut failures = Vec::new();
        for doc_id in ["doc-1", "doc-2", "doc-3"] {
            failures.push(
                register_replay_failure(&peerstore, &peer, incarnation, doc_id, "notes").await,
            );
        }
        // The live push's marker carries a generation allocated after the
        // replay's, so the replay's refresh finds a newer one holding it.
        let raw = storage::namespace::NamespacedStore::new(
            store.clone(),
            storage::namespace::Namespace::Peerstore,
        );
        let mut txn = raw.new_txn(false).await.unwrap();
        txn.set(
            &storage::keys::peerstore::ReplicatorRetryDocIDKey::new(peer.as_str(), "doc-1").bytes(),
            &storage::stores::peerstore::encode_retry_marker_generation(u64::MAX),
        )
        .await
        .unwrap();
        txn.commit().await.unwrap();

        persist_owned_replay_failures(&peerstore, &peer, incarnation, &failures)
            .await
            .unwrap();

        let markers = peerstore.get_retry_documents(peer.as_str()).await.unwrap();
        let generation = |doc_id: &str| {
            markers
                .iter()
                .find(|marker| marker.doc_id == doc_id)
                .map(|marker| marker.generation)
        };
        assert_eq!(
            generation("doc-1"),
            Some(u64::MAX),
            "the newer marker stays"
        );
        let refreshed_doc_2 = generation("doc-2").expect("doc-2 kept its retry marker");
        let refreshed_doc_3 = generation("doc-3").expect("doc-3 kept its retry marker");
        assert_ne!(
            refreshed_doc_2, failures[1].marker_generation,
            "doc-2's owned marker was refreshed"
        );
        assert_ne!(
            refreshed_doc_3, failures[2].marker_generation,
            "doc-3's owned marker was refreshed"
        );
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            p2p::ReplicatorInfo::from_bytes(&saved).unwrap().status,
            p2p::ReplicatorStatus::Inactive
        );
    })
    .unwrap()
}

/// Removing a collection mid-replay rewrites the peer under a new incarnation
/// (`ReplicatorIncarnation.tla` ReplayMark). The replay that began under the
/// old one must register no marker and send nothing for the removed
/// collection after that, so the new install's retry sweep has nothing of it
/// to send.
fn body_sdl(name: &str) -> String {
    format!("type {name} {{ body: String }}")
}

fn collection_id_of(name: &str) -> String {
    crate::common::schema::parsed(&body_sdl(name)).collection_id
}

#[test]
fn a_replay_outlived_by_a_collection_removal_registers_nothing_for_it() {
    workers::block_on(async {
        let db = Arc::new(
            db::DB::from_arc(Arc::new(storage::RegolithStore::in_memory().unwrap())).unwrap(),
        );
        db.set_network(edge::testing::edge());
        let mut removed_docs = Vec::new();
        for name in ["Kept", "Removed"] {
            db.add_collection(&defra_core::RequestContext::ambient(), &body_sdl(name))
                .await
                .unwrap();
            let schema = db.get_collection(name).unwrap().unwrap().schema_arc();
            let mutator = db::AutoCommitMutator::new(db.clone());
            for index in 0..3 {
                let mut doc = document::Document::new(schema.clone());
                doc.set("body", format!("{name}-{index}")).unwrap();
                let created = query::mutator::DocMutator::create(&mutator, name, doc)
                    .await
                    .unwrap();
                if name == "Removed" {
                    removed_docs.push(created.doc_id.to_string());
                }
            }
        }
        let peer = PeerId::new("peer-reconfigured".to_owned());
        let peerstore = Arc::new(db.peerstore());
        let installed = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec![collection_id_of("Kept"), collection_id_of("Removed")],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &installed.to_bytes().unwrap())
            .await
            .unwrap();
        let install_incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();

        // The first PushLog lands while the replay is still in the kept
        // collection; the receiver refuses every head, so each one stays a
        // retry obligation of whichever install the replay writes it for.
        let removed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reconfigure = {
            let (peerstore, peer, removed) = (peerstore.clone(), peer.clone(), removed.clone());
            Arc::new(move |_doc: String| {
                let (peerstore, peer, removed) = (peerstore.clone(), peer.clone(), removed.clone());
                Box::pin(async move {
                    if !removed.swap(true, Ordering::SeqCst) {
                        let kept = p2p::ReplicatorInfo::from_raw(
                            peer.to_string(),
                            vec![collection_id_of("Kept")],
                            Vec::new(),
                        );
                        peerstore
                            .create_replicator(peer.as_str(), &kept.to_bytes().unwrap())
                            .await
                            .unwrap();
                    }
                }) as futures::future::BoxFuture<'static, ()>
            })
        };
        let (sent, received) = regolith::sync::bounded(64);
        let transport = ConnectedPeerTransport::new("local", peer.as_str())
            .with_replies(false, sent)
            .with_reply_hook(reconfigure);

        let result = db::merge::push_existing_docs_with_config(
            &transport,
            &db,
            None,
            &peer,
            &["Kept".to_owned(), "Removed".to_owned()],
            &p2p::ReplicatorInfo::from_raw(peer.to_string(), Vec::new(), Vec::new()),
            db::merge::PushExistingDocsSeOptions::default(),
            ReplayPushConfig {
                install_incarnation: Some(install_incarnation),
                max_concurrent_document_tasks: 1,
                max_concurrent_outbound_pushes: 1,
                ..Default::default()
            },
            &p2p::EqOnlyFilterMatcher,
            &p2p::sync::HeadHintCarAuthority::default(),
        )
        .await;

        assert!(removed.load(Ordering::SeqCst));
        assert_ne!(
            peerstore
                .get_replicator_incarnation(peer.as_str())
                .await
                .unwrap(),
            Some(install_incarnation)
        );
        let error = result.expect_err("a replay outlived by its install must report it");
        assert!(error.to_string().contains("reconfigured"), "{error}");
        assert_eq!(removed_docs.len(), 3);
        while let Some(request) = received.try_recv() {
            assert!(
                !removed_docs.contains(&request.doc_id),
                "the outlived replay sent removed document {}",
                request.doc_id
            );
        }
        let markers = peerstore.get_retry_documents(peer.as_str()).await.unwrap();
        for marker in &markers {
            assert!(
                !removed_docs.contains(&marker.doc_id)
                    && marker.collection_id != collection_id_of("Removed"),
                "the outlived replay left a retry marker for the removed collection: {}",
                marker.doc_id
            );
        }
    })
    .unwrap()
}

#[test]
fn forgotten_peer_cannot_be_resurrected_by_unfinished_replay() {
    workers::block_on(async {
        use storage::RegolithStore;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = storage::stores::Peerstore::new(store.clone());
        let peer = PeerId::new("peer-durable".to_string());
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec!["collection".to_string()],
            Vec::new(),
        );
        peerstore
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();

        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let persistence_peer = peer.clone();
        let persistence_store = storage::stores::Peerstore::new(store.clone());
        let failure = register_replay_failure(
            &persistence_store,
            &persistence_peer,
            incarnation,
            "doc-1",
            "collection",
        )
        .await;
        let failures = [failure];
        let (persisted, deleted) = futures::join!(
            persist_owned_replay_failures(
                &persistence_store,
                &persistence_peer,
                incarnation,
                &failures
            ),
            peerstore.delete_replicator(peer.as_str()),
        );
        persisted.unwrap();
        deleted.unwrap();
        assert!(!peerstore.has_replicator(peer.as_str()).await.unwrap());
        assert!(peerstore
            .get_retry_documents(peer.as_str())
            .await
            .unwrap()
            .is_empty());
        assert!(peerstore
            .get_retry_info(peer.as_str())
            .await
            .unwrap()
            .is_none());
    })
    .unwrap()
}

/// The first history replay has a replicator row but no retry schedule yet.
/// A backpressure hint arriving then must still land: reschedule reports
/// "nothing written", and the hint is seeded as the initial schedule instead
/// of being dropped. A gone replicator stays a success with no row written.
#[test]
fn a_first_replay_hint_seeds_the_missing_retry_schedule() {
    workers::block_on(async {
        use storage::stores::Peerstore;
        use storage::RegolithStore;

        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let peerstore = Peerstore::new(store.clone());
        let peer = PeerId::new("peer-seed".to_string());
        peerstore
            .create_replicator("peer-seed", b"replicator")
            .await
            .unwrap();

        // retry_after only fires on a backpressure reply, never on plain success.
        let mut reply = PushLogReply::success("message");
        reply.err_message = Some(p2p::error::RATE_LIMITED_MESSAGE.to_string());
        reply.retry_after_ms = Some(45_000);
        persist_retry_after(&peerstore, &peer, &reply)
            .await
            .unwrap();

        let incarnation = peerstore
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let failure = register_replay_failure(
            &peerstore,
            &peer,
            incarnation,
            "doc-seed",
            "collection-seed",
        )
        .await;
        persist_owned_replay_failures(&peerstore, &peer, incarnation, &[failure])
            .await
            .unwrap();
        peerstore.activate_retry_peer(peer.as_str()).await.unwrap();
        let remaining = remaining_retry_after(&peerstore, &peer)
            .await
            .unwrap()
            .expect("the hint landed as a schedule");
        assert!(
            remaining > Duration::from_secs(40),
            "the seeded deadline honors the hint; got {remaining:?}"
        );

        // A replicator that is gone: no row written, still a success.
        let gone = PeerId::new("peer-gone".to_string());
        persist_retry_after(&peerstore, &gone, &reply)
            .await
            .unwrap();
        assert!(peerstore
            .get_retry_info("peer-gone")
            .await
            .unwrap()
            .is_none());
    })
    .unwrap()
}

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

#[test]
fn replay_without_a_replicator_row_is_an_error_not_a_completion() {
    workers::block_on(async {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let db = Arc::new(db::DB::from_arc(store).unwrap());
        db.set_network(edge::testing::edge());
        let transport = ConnectedPeerTransport::new("local", "peer-gone");
        let peer = PeerId::new("peer-gone".to_string());

        let error = db::merge::push_existing_docs(
            &transport,
            &db,
            None,
            &peer,
            &["Collection".to_string()],
            &p2p::ReplicatorInfo::from_raw(peer.to_string(), Vec::new(), Vec::new()),
            db::merge::PushExistingDocsSeOptions::default(),
            &p2p::EqOnlyFilterMatcher,
            &p2p::sync::HeadHintCarAuthority::default(),
        )
        .await
        .unwrap_err();

        assert!(
            error
                .to_string()
                .contains("removed before existing-document replay"),
            "unexpected error: {error}"
        );
    })
    .unwrap()
}

/// Rewrites one replicator row, keeping its incarnation, just before the
/// second peerstore transaction: after the replay's retry marker, before its
/// status flip.
struct RewriteBeforeSecondTransact {
    inner: Arc<storage::RegolithStore>,
    transactions: AtomicUsize,
    peer_id: String,
    rewritten: Vec<u8>,
}

impl storage::corekv::private::Sealed for RewriteBeforeSecondTransact {}

#[async_trait::async_trait]
impl storage::corekv::Store for RewriteBeforeSecondTransact {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(
        &self,
        readonly: bool,
    ) -> storage::corekv::Result<Box<dyn storage::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        if self.transactions.fetch_add(1, Ordering::SeqCst) == 1 {
            use storage::corekv::{Key as _, Writer as _};
            let peerstore = storage::namespace::NamespacedStore::new(
                self.inner.clone(),
                storage::namespace::Namespace::Peerstore,
            );
            let mut txn = peerstore.new_txn(false).await.unwrap();
            txn.set(
                &storage::keys::ReplicatorKey::new(self.peer_id.as_str()).bytes(),
                &self.rewritten,
            )
            .await
            .unwrap();
            txn.commit().await.unwrap();
        }
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

/// Another writer rewrites the row under the same incarnation (here, a new
/// address) after the replay read it and before its status flip. The flip
/// must still land, on top of that rewrite: the install is still current.
#[test]
fn a_same_incarnation_rewrite_does_not_skip_the_inactive_flip() {
    workers::block_on(async {
        let peer = PeerId::new("peer-rewritten".to_string());
        let info = p2p::ReplicatorInfo::from_raw(
            peer.to_string(),
            vec!["collection".to_string()],
            Vec::new(),
        );
        let mut rewritten = info.clone();
        rewritten.addresses.push(
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a@127.0.0.1:9171"
                .to_string(),
        );
        let store = Arc::new(RewriteBeforeSecondTransact {
            inner: Arc::new(storage::RegolithStore::in_memory().unwrap()),
            transactions: AtomicUsize::new(0),
            peer_id: peer.to_string(),
            rewritten: rewritten.to_bytes().unwrap(),
        });
        let setup = storage::stores::Peerstore::new(store.inner.clone());
        setup
            .create_replicator(peer.as_str(), &info.to_bytes().unwrap())
            .await
            .unwrap();
        let incarnation = setup
            .get_replicator_incarnation(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let failure =
            register_replay_failure(&setup, &peer, incarnation, "doc-1", "collection").await;

        let peerstore = storage::stores::Peerstore::new(store.clone());
        persist_owned_replay_failures(&peerstore, &peer, incarnation, &[failure])
            .await
            .unwrap();

        assert!(
            store.transactions.load(Ordering::SeqCst) >= 2,
            "the rewrite must have run between the marker and the flip"
        );
        let saved = peerstore
            .get_replicator(peer.as_str())
            .await
            .unwrap()
            .unwrap();
        let saved = p2p::ReplicatorInfo::from_bytes(&saved).unwrap();
        assert_eq!(
            saved.addresses, rewritten.addresses,
            "the other writer's rewrite stands"
        );
        assert_eq!(
            saved.status,
            p2p::ReplicatorStatus::Inactive,
            "a same-incarnation rewrite must not skip the replay's Inactive flip"
        );
    })
    .unwrap()
}

pub(super) trait BeforeReplyCallback:
    Fn(String) -> futures::future::BoxFuture<'static, ()>
{
}

impl<CallbackImplementation> BeforeReplyCallback for CallbackImplementation where
    CallbackImplementation: Fn(String) -> futures::future::BoxFuture<'static, ()> + ?Sized
{
}
