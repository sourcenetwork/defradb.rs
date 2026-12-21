use super::*;

#[test]
#[mantra_macros::req_test("defra.net.merge.dependency_commit")]
fn a_batch_retry_discards_uncommitted_wakes() {
    workers::block_on(super::super::retry_wakes::check_retry(|handler, block| {
        Box::new(BatchMergeRetryAttempt {
            handler,
            blocks: vec![block],
            retry_deks: vec![retry_decryption_keys()],
            prefetch_requested: vec![Arc::new(AtomicBool::new(false))],
            restore: false,
        })
    }))
    .unwrap();
}
