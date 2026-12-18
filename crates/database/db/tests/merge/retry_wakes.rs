use super::*;
use blockstore::{Blockstore as _, DefraBlockstore};
use defra_core::merge::{MergeBlock, MergeHandler as _};
use defra_core::{CompositeDeltaPayload, DAGLink, LwwDeltaPayload};
use storage::{corekv, RegolithStore};

type Handler = DbMergeHandler<DefraBlockstore>;

struct CompetingDelivery {
    attempt: corekv::RetryAttempt,
    handler: Handler,
    delivery: MergeBlock,
}

impl corekv::RetryAttemptFn for CompetingDelivery {
    fn run<'a>(
        &'a mut self,
        retry: &'a mut dyn corekv::RetryTxn,
    ) -> corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            let retried = retry.previous_conflict().is_some();
            self.attempt.run(retry).await?;
            let block = &self.delivery;
            if retried {
                // This attempt skipped the already committed grant. It owes no release.
                assert_eq!(self.handler.recorded_wake_count(), 0);
            } else {
                assert_eq!(self.handler.recorded_wake_count(), 1);
                assert!(!self.handler.has_merged_composite(&block.cid));
                // The second delivery wins the applied-key race before the first commits.
                let winner = self
                    .handler
                    .handle_block(
                        &block.cid,
                        &block.block_data,
                        BlockMetadata::normal(
                            &block.doc_id,
                            &block.collection_id,
                            &block.creator,
                            None,
                            false,
                        ),
                    )
                    .await
                    .unwrap();
                assert!(winner.is_merged());
                assert!(self.handler.has_merged_composite(&block.cid));
                assert_eq!(self.handler.recorded_wake_count(), 1);

                // Redelivery through the batch entry must not clear the losing
                // attempt's keys either. Only its own retry may discard them.
                let outcomes = self
                    .handler
                    .try_batch_merge(std::slice::from_ref(block))
                    .await
                    .unwrap();
                assert!(matches!(outcomes.as_slice(), [Ok(_)]));
                assert_eq!(self.handler.recorded_wake_count(), 1);
            }
            Ok(Box::new(retried) as corekv::RetryAttemptValue)
        })
    }
}

type MakeAttempt = fn(Handler, MergeBlock) -> corekv::RetryAttempt;

pub(super) async fn check_retry(make_attempt: MakeAttempt) {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let db = Arc::new(DB::from_arc(store.clone()).unwrap());
    let grants = db
        .add_collection(
            &defra_core::RequestContext::ambient(),
            "type Grants { writer: String @immutable }",
        )
        .await
        .unwrap()
        .remove(0);
    let blocks = Arc::new(DefraBlockstore::new(store.clone(), true));
    let field = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: "writer".into(),
            priority: 1,
            collection_version_id: grants.version_id.clone(),
            data: crate::block::builder::encode_value_as_cbor(&NormalValue::String("ada".into()))
                .unwrap(),
        }),
        vec![],
        vec![],
    );
    let writer = field.generate_cid().unwrap();
    blocks
        .put(&writer, &field.to_dag_cbor().unwrap())
        .await
        .unwrap();
    let grant = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: grants.version_id,
            priority: 1,
            status: 1,
        }),
        vec![],
        vec![DAGLink::new("writer", writer)],
    );
    let cid = grant.generate_cid().unwrap();
    let delivery = MergeBlock {
        cid,
        block_data: grant.to_dag_cbor().unwrap().into(),
        doc_id: crate::block::builder::derive_doc_id(&cid),
        collection_id: grants.collection_id,
        creator: "peer".into(),
        sender_peer: None,
        is_explicit_replicator: false,
        explicit_replay_authorization: None,
        verified_creator: None,
    };
    blocks.put(&cid, &delivery.block_data).await.unwrap();
    let handler = DbMergeHandler::new(db.clone(), blocks)
        .with_retry_inputs(Arc::new(query::prepared::PreparedInputMemo::default()))
        .with_fresh_wakes();
    let attempt = make_attempt(handler.clone(), delivery.clone());
    let retried = corekv::transact::<_, bool>(
        &*store,
        db.options().retry_options(),
        None,
        Box::new(CompetingDelivery {
            attempt,
            handler,
            delivery,
        }),
    )
    .await
    .unwrap();
    assert!(
        retried,
        "the losing merge must re-enter its attempt after the conflict"
    );
}
