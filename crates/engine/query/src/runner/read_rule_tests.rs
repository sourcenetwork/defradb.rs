//! The read rule asked about a document by a DocID that is not canonical, on
//! the transaction's path and on the prepared-input path.

use std::sync::Arc;

use acp::{DocumentACP, Identity, LocalDocumentACP, MemoryAcpStore};
use identity::Did;

use crate::prepared::PreparedInputMemo;
use crate::test_utils::MockFetcher;
use crate::txn::check_doc_read_access_with_prepared_inputs;
use crate::{QueryError, QueryRunner};

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const DOC: &str = "bae-0f8fad5b-d9cb-469f-a165-70867728950e";
const SPELLED: &str = "bae-0F8FAD5B-D9CB-469F-A165-70867728950E";

async fn private_document() -> Arc<LocalDocumentACP> {
    let acp = Arc::new(LocalDocumentACP::new(Arc::new(MemoryAcpStore::new())));
    let owner = Did::new(OWNER).unwrap();
    acp.register_doc_object(&owner, "policy", "users", DOC, &[])
        .await
        .unwrap();
    acp
}

async fn read(
    acp: &LocalDocumentACP,
    doc_id: &str,
    inputs: Option<&PreparedInputMemo>,
) -> crate::Result<bool> {
    check_doc_read_access_with_prepared_inputs(
        acp,
        None,
        &Identity::Anonymous,
        "policy",
        "users",
        "collection",
        false,
        doc_id,
        inputs,
    )
    .await
}

fn refused(error: &QueryError) -> bool {
    error.to_string().contains(&format!(
        "document ID {SPELLED} is not in its canonical form"
    ))
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn a_transaction_read_of_a_spelled_document_is_refused() {
    workers::block_on(async {
        let acp = private_document().await;

        assert!(!read(&acp, DOC, None).await.unwrap());
        let error = read(&acp, SPELLED, None).await.unwrap_err();
        assert!(refused(&error), "{error}");
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.lookup")]
fn a_prepared_read_of_a_spelled_document_is_refused() {
    workers::block_on(async {
        let acp = private_document().await;
        let runner = QueryRunner::new(MockFetcher::new(), Vec::new()).with_acp(acp.clone());
        let memo = PreparedInputMemo::default();

        let Err(QueryError::NeedsInput(request)) = read(&acp, SPELLED, Some(&memo)).await else {
            panic!("the read waits for the registration state");
        };
        let error = runner
            .resolve_acp_decision_input(&request)
            .await
            .unwrap_err();
        assert!(refused(&error), "{error}");
    })
    .unwrap()
}
