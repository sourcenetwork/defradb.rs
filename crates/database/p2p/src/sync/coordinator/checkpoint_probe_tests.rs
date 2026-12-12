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

async fn fetch_with_verifier(root_only: bool, completed: bool) -> Vec<Vec<Cid>> {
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
    local
        .put(&root, &block.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let transport = TestTransport::new(
        local.clone(),
        RapidHashMap::from_iter([(field, field_data)]),
    );
    transport
        .root_only_replies
        .store(root_only, Ordering::Release);
    let completion = crate::sync::manager::BlockSyncCompletionTracker::default();
    if completed {
        transport.set_early_success_completion(completion.clone());
    }
    let provider = PeerId::new("provider".to_owned());
    let context = DagFetchContext::new(
        "doc".to_owned(),
        String::new(),
        String::new(),
        provider.clone(),
    )
    .with_checkpoint_receiver(Arc::new(Receiver))
    .with_block_sync_completions(completion);
    let outcome = poll_fetch_blocks(
        &root,
        &[field],
        &transport,
        &local,
        &provider,
        &context,
        ClosureDepth::initial(),
    )
    .await;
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
    assert_eq!(fetch_with_verifier(false, true).await.len(), 1);
}

#[nuclei::test(start_paused = true)]
async fn completed_rooted_gap_gets_one_exact_probe() {
    assert_eq!(fetch_with_verifier(true, true).await.len(), 2);
}

#[nuclei::test(start_paused = true)]
async fn unfinished_rooted_response_does_not_start_a_probe() {
    assert_eq!(fetch_with_verifier(true, false).await.len(), 1);
}
