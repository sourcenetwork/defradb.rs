use super::*;
use crate::sync::car::doc_dag::{updates, DocDag};
use crate::sync::coordinator::haves::haves_from_heads;

/// The receiver holds a document's history and is told of a new head: on the
/// steady path, a deep concurrent branch, and with nothing held. Each fetch is
/// one request naming the root, with no depth cut, serving exactly what is
/// missing; a receiver holding nothing gets the whole DAG in that request.
#[nuclei::test(threads = 0)]
async fn a_fetch_naming_its_haves_is_served_only_the_missing_blocks() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    // (held updates, the provider's further updates, whether the receiver
    // made a concurrent update of its own)
    for (held, further, concurrent) in [(500, 1, false), (60, 200, true), (0, 40, false)] {
        let (provider, receiver) = (store(), store());
        let mut base = DocDag::default();
        let history = updates(&mut base, held, 1);
        let (mut theirs, mut ours) = (base.clone(), base.clone());
        let missing = updates(&mut theirs, further, 2);
        let local = if concurrent {
            updates(&mut ours, 1, 3)
        } else {
            Vec::new()
        };
        for (cid, data) in history.iter().chain(&missing) {
            provider.put(cid, data).await.unwrap();
        }
        for (cid, data) in history.iter().chain(&local) {
            receiver.put(cid, data).await.unwrap();
        }
        let haves = haves_from_heads(receiver.as_ref(), ours.heads()).await;
        let (head, _) = missing.last().unwrap().clone();
        let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
        transport.set_closure_provider(provider);
        let (event_tx, mut event_rx) = mpsc::channel(1);

        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            head,
            DagFetchContext::new(
                "doc-id".to_string(),
                "collection-id".to_string(),
                "creator-id".to_string(),
                PeerId::new("remote-peer".to_string()),
            )
            .with_haves(haves),
            DagFetchLimiter::new(2),
            diagnostics(),
        )
        .await;

        assert!(matches!(
            event_rx.recv().await,
            Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == head
        ));
        for (cid, _) in &missing {
            assert!(receiver.has(cid).await.unwrap());
        }
        assert_eq!(
            transport.closure_rounds(),
            vec![(ClosureDepth::whole().get(), missing.len())],
            "held {held}"
        );
    }
}

/// Gossip stored a document's new update before its history arrived: the
/// receiver holds the root and its field block, not the updates below it.
/// The fetch names both present, so the provider walks through them and
/// sends only the missing updates, never the blocks the receiver holds.
#[nuclei::test(threads = 0)]
async fn a_held_root_is_named_present_and_not_sent_back() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let (provider, receiver) = (store(), store());
    let mut theirs = DocDag::default();
    let history = updates(&mut theirs, 30, 1);
    let ours = theirs.clone();
    let missing = updates(&mut theirs, 20, 2);
    let gossiped = theirs.update(&["name"], 9);
    for (cid, data) in history.iter().chain(&missing).chain(&gossiped) {
        provider.put(cid, data).await.unwrap();
    }
    for (cid, data) in history.iter().chain(&gossiped) {
        receiver.put(cid, data).await.unwrap();
    }
    let haves = haves_from_heads(receiver.as_ref(), ours.heads()).await;
    let (head, _) = gossiped.last().unwrap().clone();
    let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
    transport.set_closure_provider(provider);
    let (event_tx, mut event_rx) = mpsc::channel(1);

    poll_fetch_dag(
        transport.clone(),
        receiver.clone(),
        event_tx,
        head,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_haves(haves)
        .with_rooted_provider_discovery(),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == head
    ));
    assert_eq!(
        transport.closure_rounds(),
        vec![(ClosureDepth::whole().get(), missing.len())],
        "the gossiped blocks are named present and not sent"
    );
}

/// A root the document claim remembered as completed, then deleted locally
/// (as a history prune deletes an old composite and its field blocks, or only
/// a field block while the composite stays), is still named as a have. The
/// provider leaves out its closure and the next head above it can never
/// complete.
#[nuclei::test(start_paused = true)]
async fn a_completed_root_deleted_by_a_prune_is_not_named_as_a_have() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    // Full prune deletes r3's composite and fields; partial prune keeps r3's
    // composite and deletes only one field, so root existence alone passes.
    for delete_composite in [true, false] {
        let (provider, receiver) = (store(), store());
        let mut base = DocDag::default();
        let history = updates(&mut base, 3, 1);
        // Third update: two field blocks and its composite, the root first fetched.
        let pruned_blocks = if delete_composite {
            history[5..8].to_vec()
        } else {
            history[5..6].to_vec()
        };
        let case = if delete_composite {
            "full prune"
        } else {
            "field prune"
        };
        let r3 = history[7].0;
        let mut their_dag = base.clone();
        let newer = updates(&mut their_dag, 1, 2);
        let r4 = newer.last().unwrap().0;
        let mut local_dag = base.clone();
        let local = updates(&mut local_dag, 1, 9);
        let r5 = local.last().unwrap().0;
        for (cid, data) in history.iter().chain(&newer) {
            provider.put(cid, data).await.unwrap();
        }
        let limiter = DagFetchLimiter::new(2);
        let diagnostics = diagnostics();
        let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
        transport.set_closure_provider(provider.clone());
        let context = || {
            DagFetchContext::new(
                "doc-id".to_string(),
                "collection-id".to_string(),
                "creator-id".to_string(),
                PeerId::new("remote-peer".to_string()),
            )
        };

        // The first fetch of r3 completes and the claim remembers r3.
        let (event_tx, mut event_rx) = mpsc::channel(1);
        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            r3,
            context(),
            limiter.clone(),
            diagnostics.clone(),
        )
        .await;
        assert!(matches!(
            event_rx.recv().await,
            Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == r3
        ));

        // A local update supersedes r3 and a prune deletes r3's blocks (or
        // just a field block while keeping its composite).
        for (cid, data) in &local {
            receiver.put(cid, data).await.unwrap();
        }
        for (cid, _) in &pruned_blocks {
            receiver.delete(cid).await.unwrap();
        }
        if !delete_composite {
            assert!(receiver.has(&r3).await.unwrap());
        }

        // Sanity: with a fresh limiter (no stale completed root) the same fetch
        // completes. Then delete r3's blocks again and fetch with the limiter
        // that remembers r3.
        let (event_tx, mut event_rx) = mpsc::channel(1);
        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            r4,
            context().with_haves(vec![r5]),
            DagFetchLimiter::new(2),
            diagnostics.clone(),
        )
        .await;
        assert!(
            matches!(
                event_rx.recv().await,
                Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == r4
            ),
            "{case}: r4 must complete from the provider even after a local prune of r3"
        );
        assert!(receiver.has(&r3).await.unwrap());
        for (cid, _) in &pruned_blocks {
            receiver.delete(cid).await.unwrap();
        }
        if !delete_composite {
            assert!(receiver.has(&r3).await.unwrap());
        }

        // The reused limiter hands the pruned r3 on as a have.
        let (event_tx, mut event_rx) = mpsc::channel(1);
        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            r4,
            context().with_haves(vec![r5]),
            limiter.clone(),
            diagnostics.clone(),
        )
        .await;
        assert!(
            matches!(
                event_rx.recv().await,
                Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == r4
            ),
            "{case}: r4 must complete from the provider even after a local prune of r3"
        );
        assert!(receiver.has(&r3).await.unwrap());
    }
}

/// A caller have captured before a local prune (as DocSync's haves name the
/// local head and its parents) is not named once its closure is gone, even
/// when the document claim hands no completed roots of its own.
#[nuclei::test(start_paused = true)]
async fn a_caller_have_pruned_while_waiting_is_not_named() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let (provider, receiver) = (store(), store());
    let mut base = DocDag::default();
    let history = updates(&mut base, 3, 1);
    let r3 = history[7].0;
    let pruned_blocks = history[5..8].to_vec();
    let mut their_dag = base.clone();
    let newer = updates(&mut their_dag, 1, 2);
    let r4 = newer.last().unwrap().0;
    let mut local_dag = base.clone();
    let local = updates(&mut local_dag, 1, 9);
    for (cid, data) in history.iter().chain(&newer) {
        provider.put(cid, data).await.unwrap();
    }
    for (cid, data) in history.iter().chain(&local) {
        receiver.put(cid, data).await.unwrap();
    }
    // DocSync captured haves before the claim (local head and its parents).
    let haves = haves_from_heads(receiver.as_ref(), local_dag.heads()).await;
    assert!(haves.contains(&r3), "caller haves name r3: {haves:?}");
    // Prune r3's composite and fields while the fetch waits for the claim.
    for (cid, _) in &pruned_blocks {
        receiver.delete(cid).await.unwrap();
    }
    let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
    transport.set_closure_provider(provider);
    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        receiver.clone(),
        event_tx,
        r4,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_haves(haves),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;
    assert!(
        matches!(event_rx.recv().await, Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == r4),
        "r4 must complete even when a caller have was pruned while waiting"
    );
}

/// Supplied haves (including a handed root) keep their place under
/// `MAX_HAVE_CIDS`: a walk-found merged head past the cap must not evict one.
#[nuclei::test(threads = 0)]
async fn supplied_haves_keep_the_cap_over_walk_found_merged_heads() {
    let store = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let mut dag = DocDag::default();
    let history = updates(&mut dag, 17, 1);
    let root_blocks = updates(&mut dag, 1, 2);
    for (cid, data) in history.iter().chain(&root_blocks) {
        store.put(cid, data).await.unwrap();
    }
    let merged_head = history.last().unwrap().0;
    store.mark_as_merged(&merged_head).await.unwrap();
    let (root, root_data) = root_blocks.last().unwrap();
    let supplied: Vec<Cid> = history[..MAX_HAVE_CIDS]
        .iter()
        .map(|(cid, _)| *cid)
        .collect();

    let held = held_below_root(store.as_ref(), *root, root_data, &supplied).await;

    assert!(
        supplied.iter().all(|cid| held.haves.contains(cid)),
        "every supplied have must survive the cap: {:?}",
        held.haves
    );
}

/// A partial root-named response switches the rest of the fetch to advancing
/// frontier requests; restarting at the root would traverse the same capped
/// prefix again.
#[nuclei::test(start_paused = true)]
async fn a_partial_rooted_response_moves_later_requests_to_the_frontier() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let (provider, receiver) = (store(), store());
    let mut dag = DocDag::default();
    let history = updates(&mut dag, 8, 1);
    let (root, root_data) = history.last().unwrap().clone();
    // The provider holds the root and both blocks it links: the root-named
    // reply delivers the whole watched frontier yet leaves the DAG incomplete,
    // so later requests must advance to the frontier.
    provider.put(&root, &root_data).await.unwrap();
    let last = history.len();
    for (cid, data) in &history[last - 3..last - 1] {
        provider.put(cid, data).await.unwrap();
    }
    receiver.put(&root, &root_data).await.unwrap();
    let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
    transport.set_closure_provider(provider);
    let (event_tx, _event_rx) = mpsc::channel(1);

    poll_fetch_dag(
        transport.clone(),
        receiver.clone(),
        event_tx,
        root,
        DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_rooted_provider_discovery(),
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;

    let rounds = transport.closure_rounds();
    assert!(
        rounds.len() >= 2,
        "expected a rooted request then a frontier request: {rounds:?}"
    );
    assert_eq!(rounds[0].0, ClosureDepth::whole().get());
    assert_eq!(
        rounds[1].0,
        ClosureDepth::initial().get(),
        "a partial rooted response must fall back to a frontier cut: {rounds:?}"
    );
}

/// A root-named request that observes partial progress and is then deferred
/// by local contention did not land a root-named reply: the in-place retry
/// must still be free to name the root instead of asking for a frontier.
#[nuclei::test(start_paused = true)]
async fn a_deferred_root_named_window_leaves_the_flag_clear() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let (provider, receiver) = (store(), store());
    let mut dag = DocDag::default();
    let update = dag.update(&["name"], 1);
    let (root, root_data) = update.last().unwrap().clone();
    let child = update.first().unwrap().0;
    for (cid, data) in &update {
        provider.put(cid, data).await.unwrap();
    }
    receiver.put(&root, &root_data).await.unwrap();
    let unseen = make_cid(b"unserved");
    let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
    transport.set_closure_provider(provider);
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_deferred_completion(completion.clone());
    let mut context = DagFetchContext::new(
        "doc-id".to_string(),
        "collection-id".to_string(),
        "creator-id".to_string(),
        PeerId::new("remote-peer".to_string()),
    )
    .with_block_sync_completions(completion);

    let outcome = poll_fetch_blocks(
        &root,
        &[child, unseen],
        &DynTransport::from_transport(transport.clone()),
        receiver.as_ref(),
        &PeerId::new("remote-peer".to_string()),
        &mut context,
        FetchWindow {
            depth: ClosureDepth::initial(),
            quantum_ends: None,
            failures: None,
        },
    )
    .await;

    assert_eq!(
        transport.closure_rounds(),
        vec![(ClosureDepth::whole().get(), 2)],
        "the request must name the root whole and serve both its blocks"
    );
    assert!(
        receiver.has(&child).await.unwrap(),
        "the child must have landed before the deferral"
    );
    assert_eq!(outcome, ProviderWindowOutcome::Deferred);
    assert!(
        !context.rooted_frontier_only(),
        "a Deferred window must leave rooted_frontier_only clear"
    );
}

/// DocSync builds its fetch context without rooted provider discovery. A
/// receiver holding only the newest head, or none of it, names its root on the
/// first request; a reply at the 10,000-block cap leaves the rest of the DAG
/// missing, so every later request must advance to the frontier instead of
/// repeating the root-named prefix. The first frontier request starts at the
/// initial cut, whether the root arrived from the fallback root fetch or the
/// partial walk.
#[nuclei::test(start_paused = true)]
async fn a_doc_sync_fetch_past_the_reply_cap_advances_to_the_frontier() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let provider = store();
    let mut dag = DocDag::default();
    let history = updates(&mut dag, 5_001, 1);
    let (root, root_data) = history.last().unwrap().clone();
    for (cid, data) in &history {
        provider.put(cid, data).await.unwrap();
    }
    for root_held in [true, false] {
        let receiver = store();
        if root_held {
            receiver.put(&root, &root_data).await.unwrap();
        }
        let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
        transport.set_closure_provider(provider.clone());
        let (event_tx, mut event_rx) = mpsc::channel(1);

        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            root,
            DagFetchContext::new(
                "doc-id".to_string(),
                String::new(),
                String::new(),
                PeerId::new("remote-peer".to_string()),
            )
            .with_haves(Vec::new()),
            DagFetchLimiter::new(2),
            diagnostics(),
        )
        .await;

        assert!(
            matches!(event_rx.recv().await, Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == root),
            "{root_held}: a capped root-named reply must not repeat forever"
        );
        let rounds = transport.closure_rounds();
        assert_eq!(
            rounds[0].0,
            ClosureDepth::whole().get(),
            "{root_held}: the first request names the root whole: {rounds:?}"
        );
        assert!(
            rounds.len() > 1,
            "{root_held}: the capped reply needs later requests: {rounds:?}"
        );
        assert_eq!(
            rounds[1].0,
            ClosureDepth::initial().get(),
            "{root_held}: the first frontier request after a root-named reply starts at the initial cut: {rounds:?}"
        );
    }
}

/// A shed first provider must not poison provider rotation: the alternate
/// still names the root whole, so the receiver's held history is left out
/// instead of being re-sent at a depth cut.
#[nuclei::test(start_paused = true)]
async fn a_busy_first_provider_leaves_the_root_named_for_the_alternate() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let provider = store();
    let mut base = DocDag::default();
    let history = updates(&mut base, 9, 1);
    let mut theirs = base.clone();
    let root_update = updates(&mut theirs, 1, 2);
    for (cid, data) in history.iter().chain(&root_update) {
        provider.put(cid, data).await.unwrap();
    }
    let (root, root_data) = root_update.last().unwrap().clone();
    for rooted_discovery in [false, true] {
        let receiver = store();
        for (cid, data) in &history {
            receiver.put(cid, data).await.unwrap();
        }
        receiver.put(&root, &root_data).await.unwrap();
        let haves = haves_from_heads(receiver.as_ref(), base.heads()).await;
        let transport = TestTransport::new(receiver.clone(), RapidHashMap::new());
        transport.set_closure_provider(provider.clone());
        let completions = crate::sync::manager::BlockSyncCompletionTracker::default();
        transport
            .busy_providers
            .insert("remote-peer".to_string(), completions.clone());
        let (event_tx, mut event_rx) = mpsc::channel(1);
        let context = DagFetchContext::new(
            "doc-id".to_string(),
            "collection-id".to_string(),
            "creator-id".to_string(),
            PeerId::new("remote-peer".to_string()),
        )
        .with_haves(haves.clone())
        .with_alternate_providers(vec![PeerId::new("alt-peer".to_string())])
        .with_block_sync_completions(completions);
        let context = if rooted_discovery {
            context.with_rooted_provider_discovery()
        } else {
            context
        };

        poll_fetch_dag(
            transport.clone(),
            receiver.clone(),
            event_tx,
            root,
            context,
            DagFetchLimiter::new(2),
            diagnostics(),
        )
        .await;

        assert!(
            matches!(event_rx.recv().await, Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == root)
        );
        let rounds = transport.closure_rounds();
        assert_eq!(
            rounds,
            vec![
                (ClosureDepth::whole().get(), 0),
                (ClosureDepth::whole().get(), 2),
            ],
            "{rooted_discovery}: the busy provider must leave the alternate naming the root, serving only the missing root fields: {rounds:?}"
        );
    }
}
