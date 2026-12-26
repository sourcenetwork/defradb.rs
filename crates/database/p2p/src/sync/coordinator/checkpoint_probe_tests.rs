use super::*;
use crate::access::{BlockClass, BlockClassifier};

struct Receiver;

#[async_trait]
impl BlockClassifier for Receiver {
    async fn classify(&self, _cid: &Cid, _data: &[u8]) -> BlockClass {
        BlockClass::Allow
    }

    fn receives_checkpoints(&self) -> bool {
        true
    }
}

async fn fetch_with_verifier(root_only: bool, completed: bool, durable: bool) -> Vec<Vec<Cid>> {
    let local = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let field_data = encode_ipld(ipld!({ "value": 1 }));
    let field = make_cid(&field_data);
    let block = defra_core::Block::new(
        defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
            collection_version_id: "version".to_owned(),
            priority: 1,
            status: 1,
        }),
        Vec::new(),
        vec![defra_core::DAGLink::new("field".to_owned(), field)],
    );
    let root = block.generate_cid().unwrap();
    let mut transport = TestTransport::new(
        local.clone(),
        RapidHashMap::from_iter([(root, block.to_dag_cbor().unwrap()), (field, field_data)]),
    );
    transport.durable_completion = durable;
    transport
        .root_only_replies
        .store(root_only, Ordering::Release);
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    if completed {
        transport.set_early_success_completion(completion.clone());
    }
    let provider = PeerId::new("provider".to_owned());
    let mut context = DagFetchContext::new(
        "doc".to_owned(),
        String::new(),
        String::new(),
        provider.clone(),
    )
    .with_checkpoint_receiver(Arc::new(Receiver))
    .with_block_sync_completions(completion);
    let started = Instant::now();
    let outcome = poll_fetch_blocks(
        &root,
        &[field],
        &DynTransport::from_transport(transport.clone()),
        local.as_ref(),
        &provider,
        &mut context,
        ClosureDepth::initial(),
    )
    .await;
    if durable {
        assert!(started.elapsed() < SUCCESS_LANDING_GRACE);
    }
    let batches = transport.sync_batches();
    assert_eq!(batches[0], vec![root]);
    if root_only && !completed {
        assert_eq!(outcome, ProviderWindowOutcome::Stalled);
        assert!(!local.has(&field).await.unwrap());
    } else {
        assert_eq!(outcome, ProviderWindowOutcome::Complete);
        assert!(local.has(&field).await.unwrap());
    }
    if batches.len() > 1 {
        assert_eq!(batches[1], vec![field]);
    }
    batches
}

#[nuclei::test(start_paused = true)]
async fn verifier_keeps_the_one_request_rooted_fast_path() {
    assert_eq!(fetch_with_verifier(false, true, false).await.len(), 1);
}

#[nuclei::test(start_paused = true)]
async fn completed_rooted_gap_gets_one_exact_probe() {
    assert_eq!(fetch_with_verifier(true, true, false).await.len(), 2);
}

#[nuclei::test(start_paused = true)]
async fn unfinished_rooted_response_does_not_start_a_probe() {
    assert_eq!(fetch_with_verifier(true, false, false).await.len(), 1);
}

#[nuclei::test(start_paused = true)]
async fn a_rooted_reply_with_a_named_have_probes_the_gap_without_reasking_the_root() {
    completed_root_probes_once(true).await;
}

#[nuclei::test(start_paused = true)]
async fn a_fresh_receiver_probes_the_gap_without_reasking_the_root() {
    completed_root_probes_once(false).await;
}

async fn completed_root_probes_once(named_have: bool) {
    let local = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    let gap_data = encode_ipld(ipld!({ "value": 1 }));
    let gap = make_cid(&gap_data);
    let have = make_cid(&encode_ipld(ipld!({ "value": 2 })));
    let block = defra_core::Block::new(
        defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
            collection_version_id: "version".into(),
            priority: 1,
            status: 1,
        }),
        vec![have],
        vec![defra_core::DAGLink::new("field", gap)],
    );
    let root = block.generate_cid().unwrap();
    let mut transport = TestTransport::new(
        local.clone(),
        RapidHashMap::from_iter([(root, block.to_dag_cbor().unwrap()), (gap, gap_data)]),
    );
    let remote = Arc::new(DefraBlockstore::new(
        Arc::new(RegolithStore::in_memory().unwrap()),
        true,
    ));
    remote
        .put(&root, &block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    transport.set_closure_provider(remote);
    transport.durable_completion = true;
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_success_completion(completion.clone());
    transport.set_root_only_replies();
    let provider = PeerId::new("provider".to_owned());
    let mut context =
        DagFetchContext::new("doc".into(), String::new(), String::new(), provider.clone())
            .with_haves(if named_have { vec![have] } else { Vec::new() })
            .with_block_sync_completions(completion)
            .with_checkpoint_receiver(Arc::new(Receiver));
    let mut completed_reply = false;
    assert_eq!(
        poll_fetch_blocks_with_reply(
            &root,
            &[root],
            &DynTransport::from_transport(transport.clone()),
            local.as_ref(),
            &provider,
            &mut context,
            ClosureDepth::initial(),
            &mut completed_reply,
        )
        .await,
        ProviderWindowOutcome::Complete
    );
    assert_eq!(
        poll_fetch_blocks_with_reply(
            &root,
            &[gap],
            &DynTransport::from_transport(transport.clone()),
            local.as_ref(),
            &provider,
            &mut context,
            ClosureDepth::initial(),
            &mut completed_reply,
        )
        .await,
        ProviderWindowOutcome::Complete
    );
    assert_eq!(transport.sync_batches(), vec![vec![root], vec![gap]]);
    assert!(!completed_reply, "the probe must consume the rooted reply");
}

#[nuclei::test(start_paused = true)]
async fn an_ordinary_deep_history_with_a_verifier_keeps_one_rooted_request() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let local = store();
    let remote = store();
    let mut blocks = Vec::new();
    for priority in 1..=12 {
        let heads = blocks.last().map(|(cid, _)| vec![*cid]).unwrap_or_default();
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
                collection_version_id: "version".into(),
                priority,
                status: 1,
            }),
            heads,
            Vec::new(),
        );
        let cid = block.generate_cid().unwrap();
        let data = block.to_dag_cbor().unwrap();
        remote.put(&cid, &data).await.unwrap();
        blocks.push((cid, data));
    }
    let (have, have_data) = &blocks[0];
    let (root, root_data) = &blocks[11];
    local.put(have, have_data).await.unwrap();
    local.put(root, root_data).await.unwrap();
    let transport = TestTransport::new(local.clone(), RapidHashMap::default());
    transport.set_closure_provider(remote);
    let provider = PeerId::new("provider".into());
    let mut context =
        DagFetchContext::new("doc".into(), String::new(), String::new(), provider.clone())
            .with_haves(vec![*have])
            .with_checkpoint_receiver(Arc::new(Receiver));
    assert_eq!(
        poll_fetch_blocks(
            root,
            &[blocks[10].0],
            &DynTransport::from_transport(transport.clone()),
            local.as_ref(),
            &provider,
            &mut context,
            ClosureDepth::initial()
        )
        .await,
        ProviderWindowOutcome::Complete
    );
    assert_eq!(transport.sync_batches(), vec![vec![*root]]);
    for (cid, _) in &blocks {
        assert!(local.has(cid).await.unwrap());
    }
}

#[nuclei::test(start_paused = true)]
async fn a_held_root_deep_history_with_a_verifier_never_probes_at_depth_zero() {
    let store = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let local = store();
    let remote = store();
    let mut blocks = Vec::new();
    for priority in 1..=12 {
        let heads = blocks.last().map(|(cid, _)| vec![*cid]).unwrap_or_default();
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
                collection_version_id: "version".into(),
                priority,
                status: 1,
            }),
            heads,
            Vec::new(),
        );
        let cid = block.generate_cid().unwrap();
        let data = block.to_dag_cbor().unwrap();
        remote.put(&cid, &data).await.unwrap();
        blocks.push((cid, data));
    }
    let (have, have_data) = &blocks[0];
    let (root, root_data) = &blocks[11];
    local.put(have, have_data).await.unwrap();
    local.put(root, root_data).await.unwrap();
    let transport = TestTransport::new(local.clone(), RapidHashMap::default());
    transport.set_closure_provider(remote);
    let provider = PeerId::new("remote-peer".into());
    let context = DagFetchContext::new("doc".into(), String::new(), String::new(), provider)
        .with_haves(vec![*have])
        .with_checkpoint_receiver(Arc::new(Receiver))
        .with_rooted_provider_discovery();
    let (event_tx, mut event_rx) = mpsc::channel(1);
    poll_fetch_dag(
        transport.clone(),
        local.clone(),
        event_tx,
        *root,
        context,
        DagFetchLimiter::new(2),
        diagnostics(),
    )
    .await;
    assert!(matches!(
        event_rx.recv().await,
        Some(SyncEvent::DagReady { root_cid, .. }) if root_cid == *root
    ));
    let rounds = transport.closure_rounds();
    assert_eq!(rounds.len(), 1, "expected one rooted closure: {rounds:?}");
    assert!(rounds.iter().all(|(depth, _)| *depth > 0));
    for (cid, _) in &blocks {
        assert!(local.has(cid).await.unwrap());
    }
}

#[nuclei::test(start_paused = true)]
async fn a_held_root_completed_reply_never_authorizes_a_probe() {
    let blockstore = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let local = blockstore();
    let remote = blockstore();
    let child_block = defra_core::Block::new(
        defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
            collection_version_id: "version".into(),
            priority: 1,
            status: 1,
        }),
        Vec::new(),
        Vec::new(),
    );
    let child = child_block.generate_cid().unwrap();
    let child_data = child_block.to_dag_cbor().unwrap();
    let root_block = defra_core::Block::new(
        defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
            collection_version_id: "version".into(),
            priority: 2,
            status: 1,
        }),
        vec![child],
        Vec::new(),
    );
    let root = root_block.generate_cid().unwrap();
    let root_data = root_block.to_dag_cbor().unwrap();
    local.put(&root, &root_data).await.unwrap();
    remote.put(&root, &root_data).await.unwrap();
    remote.put(&child, &child_data).await.unwrap();

    let mut transport = TestTransport::new(local.clone(), RapidHashMap::default());
    transport.set_closure_provider(remote);
    transport.durable_completion = true;
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    transport.set_early_success_completion(completion.clone());
    let provider = PeerId::new("remote-peer".into());
    let mut context =
        DagFetchContext::new("doc".into(), String::new(), String::new(), provider.clone())
            .with_haves(vec![root])
            .with_block_sync_completions(completion)
            .with_checkpoint_receiver(Arc::new(Receiver));
    let mut completed_reply = false;
    assert_eq!(
        poll_fetch_blocks_with_reply(
            &root,
            &[child],
            &DynTransport::from_transport(transport.clone()),
            local.as_ref(),
            &provider,
            &mut context,
            ClosureDepth::initial(),
            &mut completed_reply,
        )
        .await,
        ProviderWindowOutcome::Stalled
    );
    assert_eq!(transport.sync_batches(), vec![vec![root]]);
    assert!(!completed_reply, "a held root never earns a gap probe");
}

#[nuclei::test(start_paused = true)]
async fn an_exact_fetch_does_not_download_ancestors_when_the_receiver_has_a_have() {
    let blockstore = || {
        Arc::new(DefraBlockstore::new(
            Arc::new(RegolithStore::in_memory().unwrap()),
            true,
        ))
    };
    let local = blockstore();
    let remote = blockstore();
    let composite = |priority, parents| {
        let block = defra_core::Block::new(
            defra_core::CrdtDelta::Composite(defra_core::CompositeDeltaPayload {
                collection_version_id: "version".into(),
                priority,
                status: 1,
            }),
            parents,
            Vec::new(),
        );
        (block.generate_cid().unwrap(), block.to_dag_cbor().unwrap())
    };
    let (have, have_data) = composite(1, vec![]);
    let (ancestor, ancestor_data) = composite(2, vec![have]);
    let (cut, cut_data) = composite(3, vec![ancestor]);
    local.put(&have, &have_data).await.unwrap();
    for (cid, data) in [
        (have, have_data),
        (ancestor, ancestor_data),
        (cut, cut_data),
    ] {
        remote.put(&cid, &data).await.unwrap();
    }
    let transport = TestTransport::new(local.clone(), RapidHashMap::default());
    transport.set_closure_provider(remote);
    let provider = PeerId::new("provider".to_owned());
    let mut context =
        DagFetchContext::new("doc".into(), String::new(), String::new(), provider.clone())
            .with_haves(vec![have])
            .with_checkpoint_receiver(Arc::new(Receiver));
    assert_eq!(
        poll_fetch_blocks(
            &cut,
            &[cut],
            &DynTransport::from_transport(transport.clone()),
            local.as_ref(),
            &provider,
            &mut context,
            ClosureDepth::EXACT,
        )
        .await,
        ProviderWindowOutcome::Complete
    );
    assert!(!local.has(&ancestor).await.unwrap());
}

#[nuclei::test(start_paused = true)]
async fn a_durable_rooted_reply_probes_the_gap_without_waiting_for_landing() {
    assert_eq!(fetch_with_verifier(true, true, true).await.len(), 2);
}
