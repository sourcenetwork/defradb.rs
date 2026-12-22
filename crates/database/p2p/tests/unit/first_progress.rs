use super::*;

/// A local root is not progress by this attempt. A silent publisher must not
/// keep a clock-owned fetch from reaching an alternate that holds its child.
#[nuclei::test(start_paused = true)]
async fn a_silent_source_does_not_preempt_the_first_serving_alternate() {
    for timeout in [Duration::from_secs(30), Duration::from_secs(300)] {
        for rooted in [false, true] {
            let store = Arc::new(RegolithStore::in_memory().unwrap());
            let blockstore = Arc::new(DefraBlockstore::new(store, true));
            let (root, root_data, child, child_data) = single_child_dag();
            blockstore.put(&root, &root_data).await.unwrap();
            let transport = TestTransport::new(
                blockstore.clone(),
                RapidHashMap::from_iter([(child, child_data)]),
            );
            transport.mark_provider_dead("remote-peer");
            transport.mark_provider_dead("dead-peer");
            let manager = crate::sync::manager::SyncManager::new(
                blockstore.clone(),
                Arc::new(crate::sync::peer_state::PeerStateTracker::new()),
                crate::sync::manager::SyncConfig {
                    block_sync_timeout: timeout,
                    ..Default::default()
                },
            )
            .0;
            assert!(manager.insert_pending_dag_for_test(
                root,
                crate::sync::manager::PendingDag {
                    doc_id: "doc".to_string(),
                    collection_id: "collection".to_string(),
                    head_priority: None,
                    creator: "creator".to_string(),
                    omitted_links: false,
                    missing: RapidHashSet::from_iter([child]),
                    source_peer: Some("remote-peer".to_string()),
                    alternate_providers: vec!["dead-peer".to_string(), "alt-peer".to_string()],
                    is_explicit_replicator: false,
                    explicit_replay_authorization: None,
                    is_recovery_registered: false,
                    inserted_at: web_time::Instant::now(),
                    attempts: 0,
                    fetch_failures: 0,
                    last_fetch_error: None,
                    next_retry_at: Instant::now(),
                    key_arrival_pending: false,
                    dispatches: 0,
                    incomplete_attempts: 0,
                    merge_continuation: false,
                    storage_blocker: None,
                    origin: crate::sync::manager::pending::PendingOrigin::Push,
                    estimates: Default::default(),
                },
            ));
            let mut context = DagFetchContext::new(
                "doc".to_string(),
                "collection".to_string(),
                "creator".to_string(),
                PeerId::new("remote-peer".to_string()),
            )
            .with_alternate_providers(peers(&["dead-peer", "alt-peer"]))
            .with_block_sync_timeout(timeout)
            .with_pending_lease(manager.pending_dag_lease(root));
            if rooted {
                context = context.with_rooted_provider_discovery();
            }
            let diagnostics = diagnostics();
            let (event_tx, mut event_rx) = mpsc::channel(1);
            let outcome = poll_fetch_dag(
                transport.clone(),
                blockstore.clone(),
                event_tx.clone(),
                root,
                context.clone(),
                DagFetchLimiter::new(2),
                diagnostics.clone(),
            )
            .await;
            assert!(blockstore.has(&child).await.unwrap());
            let providers = transport.sync_providers();
            assert!(providers.iter().any(|peer| peer == "alt-peer"));
            // Waiting for silent peers can spend the quantum before the final walk.
            if outcome.0 == FetchTaskEnd::Preempted {
                poll_fetch_dag(
                    transport.clone(),
                    blockstore,
                    event_tx,
                    root,
                    context,
                    DagFetchLimiter::new(2),
                    diagnostics.clone(),
                )
                .await;
                assert!(transport.sync_providers().is_empty());
            } else {
                drop(event_tx);
            }
            let event = event_rx.recv().await;
            assert!(
                matches!(event, Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == root),
                "rooted={rooted}, timeout={timeout:?}: {outcome:?}"
            );
            assert_eq!(diagnostics.snapshot().pending_dag_fetch_exhausted, 0);
        }
    }
}
