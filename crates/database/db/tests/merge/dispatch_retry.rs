use super::*;

#[test]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn a_single_retry_discards_uncommitted_wakes() {
    workers::block_on(super::super::retry_wakes::check_retry(|handler, block| {
        Box::new(MergeRetryAttempt {
            handler,
            cid: block.cid,
            block_data: block.block_data.to_vec(),
            doc_id: Some(block.doc_id),
            collection_id: Some(block.collection_id),
            creator: Some(block.creator),
            sender_peer: block.sender_peer,
            is_explicit_replicator: block.is_explicit_replicator,
            authorization: block.explicit_replay_authorization,
            is_recovery: false,
            is_schema_block: false,
            is_embedded_type: false,
            is_restore: false,
            history_rejection: None,
        })
    }))
    .unwrap();
}
