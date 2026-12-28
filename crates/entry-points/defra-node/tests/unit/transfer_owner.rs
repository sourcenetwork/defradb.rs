//! Giving a document to another owner is refused (`defra.acp.local_owner_transfer`).

use identity::Did;

use crate::Node;

const A: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const B: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const POLICY: &str = "name: Rows\nresources:\n  - name: rows\n    relations:\n      - name: reader\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader\n      - name: share\n        expr: reader\n      - name: decrypt\n        expr: reader\n      - name: finalize\n      - name: update\n      - name: delete\n";

async fn owns(node: &Node, did: &str, doc: &str) -> bool {
    let response = node
        .execute_request(
            query::QueryRequest::new(format!("query {{ Users(docID: \"{doc}\") {{ _docID }} }}"))
                .with_identity(Some(Did::new(did).unwrap())),
        )
        .await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.unwrap()["Users"]
        .as_array()
        .is_some_and(|rows| !rows.is_empty())
}

#[test]
#[mantra_macros::req_test("defra.acp.local_owner_transfer")]
fn a_transfer_is_refused_and_changes_nothing() {
    workers::block_on(async {
        let node = Node::builder()
            .enable_signing()
            .with_identity_only()
            .build()
            .await
            .unwrap();
        let owner = defra_core::RequestContext::ambient().with_identity(Some(String::from(A)));
        let policy = node.core().create_dac_policy(&owner, POLICY).await.unwrap();
        node.with_identity(Did::new(A).unwrap())
            .add_collection(&format!(
                "type Users @policy(id: \"{policy}\", resource: \"rows\") {{ name: String }}"
            ))
            .await
            .unwrap();
        let response = node
            .execute_request(
                query::QueryRequest::new("mutation { add_Users(input: {name: \"x\"}) { _docID } }")
                    .with_identity(Some(Did::new(A).unwrap())),
            )
            .await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        let doc = response.data.unwrap()["add_Users"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_owned();

        for actor in [A, B] {
            let txn = node.new_txn(false).await.unwrap();
            let error = txn
                .acting_for(Did::new(actor).unwrap())
                .transfer_dac_object_owner("Users", &doc, B)
                .await
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(&format!(
                    "transferring the ownership of document {doc} is not supported: its owner is the author of its create in the relationship log of policy {policy}, which has no operation that moves ownership"
                )),
                "{error}"
            );
            txn.discard().await.unwrap();
        }
        assert!(owns(&node, A, &doc).await, "the owner lost the document");
        assert!(!owns(&node, B, &doc).await, "the would-be owner gained it");
        node.shutdown().await.unwrap();
    })
    .unwrap();
}
