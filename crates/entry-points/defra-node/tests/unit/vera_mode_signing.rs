//! A node whose document access control is Vera signs every block it writes:
//! signing left unset is turned on, and turning it off is refused, for the
//! node and for one write. A document it adds for nobody states in its
//! signed first block that it has no owner.

use blockstore::Blockstore as _;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use crate::staged_relationship_tests::{node_identity, provision, Remote};
use crate::{DocumentAcpProvider, Error, Node};

/// A provider that tells an absent object from a closed one, as vera.rs
/// does.
fn vera() -> Arc<Remote> {
    let remote = Remote::new();
    remote.tells_absence.store(true, Ordering::SeqCst);
    remote
}

const UNNAMED_CREATE: &str = r#"mutation { add_Record(input: {name: "nobody's"}) { _docID } }"#;

/// The first block of the one `Record` document `request` adds on `node`.
async fn first_block_of(node: &Node, request: query::QueryRequest) -> defra_core::Block {
    let added = node.execute_request(request).await;
    assert!(!added.has_errors(), "{:?}", added.errors);
    let doc = added.data.unwrap()["add_Record"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    let commits = node
        .execute(&format!(
            r#"{{ _commits(docID: "{doc}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
        ))
        .await;
    assert!(!commits.has_errors(), "{:?}", commits.errors);
    let cid: cid::Cid = commits.data.unwrap()["_commits"][0]["cid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let blocks = blockstore::DefraBlockstore::new(node.database().store().clone(), true);
    defra_core::Block::from_dag_cbor(&blocks.get(&cid).await.unwrap().expect("the block")).unwrap()
}

/// The signer of the composite block of a document the node itself creates.
async fn signer_of_a_node_write(node: &Node) -> crate::Result<String> {
    node.add_collection("type SigningFact { value: String }")
        .await
        .unwrap();
    let added = node
        .execute(r#"mutation { add_SigningFact(input: {value: "node"}) { _docID } }"#)
        .await;
    assert!(!added.has_errors(), "{:?}", added.errors);
    let doc = added.data.unwrap()["add_SigningFact"][0]["_docID"]
        .as_str()
        .unwrap()
        .to_owned();
    let commits = node
        .execute(&format!(
            r#"{{ _commits(docID: "{doc}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#
        ))
        .await;
    assert!(!commits.has_errors(), "{:?}", commits.errors);
    let cid = commits.data.unwrap()["_commits"][0]["cid"]
        .as_str()
        .unwrap()
        .to_owned();
    node.verified_block_signer_did(&cid).await
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn signing_off_on_a_vera_provider_is_refused_naming_both_settings() {
    edge::testing::edge()
        .block_on(async {
            let refused = Node::builder()
                .with_node_identity_did(node_identity())
                .with_identity_only()
                .with_document_acp_provider(DocumentAcpProvider::new(Remote::new()))
                .build()
                .await
                .err()
                .expect("signing off contradicts Vera mode");
            assert!(
                matches!(refused, Error::SigningOffInVeraMode(_)),
                "{refused:?}"
            );
            assert_eq!(
                refused.to_string(),
                "block signing is turned off by NodeBuilder::with_identity_only while \
                 NodeBuilder::with_document_acp_provider puts the node in Vera mode: a node in \
                 Vera mode signs every block it writes; remove one of the two settings"
            );
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_vera_provider_node_with_signing_unset_signs_as_an_identity_it_generates() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_document_acp_provider(DocumentAcpProvider::new(Remote::new()))
                .build()
                .await
                .unwrap();
            let node_did = node
                .node_identity_did()
                .expect("a node in Vera mode has an identity")
                .to_owned();
            assert_eq!(signer_of_a_node_write(&node).await.unwrap(), node_did);
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
fn a_local_acp_node_with_signing_off_still_writes_unsigned_blocks() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_node_identity_did(node_identity())
                .with_identity_only()
                .build()
                .await
                .unwrap();
            let error = signer_of_a_node_write(&node).await.unwrap_err();
            assert!(error.to_string().contains("no signature"), "{error}");
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

/// The refusal is the write's, not the node's: the same node writes signed
/// blocks before and after it, and nothing of the refused write is stored.
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_write_that_asks_for_no_signature_is_refused_in_vera_mode() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_node_identity_did(node_identity())
                .with_document_acp_provider(DocumentAcpProvider::new(vera()))
                .build()
                .await
                .unwrap();
            provision(&node).await;
            let mut unsigned = query::QueryRequest::new(UNNAMED_CREATE);
            unsigned.context = unsigned.context.with_signing_override(Some(false));
            let refused = node.execute_request(unsigned).await;
            assert_eq!(
                refused
                    .errors
                    .iter()
                    .map(|error| error.message.as_str())
                    .collect::<Vec<_>>(),
                [
                    "enableSigning: false is refused: this node is in Vera mode and signs every \
                  block it writes; leave enableSigning out of the write"
                ]
            );
            let rows = node.execute("{ Record { name } }").await;
            assert_eq!(rows.data.unwrap()["Record"], serde_json::json!([]));

            let mut signed = query::QueryRequest::new(UNNAMED_CREATE);
            signed.context = signed.context.with_signing_override(Some(true));
            assert!(first_block_of(&node, signed).await.signature.is_some());
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

/// Outside Vera mode the same write is taken, unsigned.
#[test]
fn a_write_that_asks_for_no_signature_is_taken_outside_vera_mode() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_node_identity_did(node_identity())
                .build()
                .await
                .unwrap();
            provision(&node).await;
            let mut unsigned = query::QueryRequest::new(UNNAMED_CREATE);
            unsigned.context = unsigned.context.with_signing_override(Some(false));
            let block = first_block_of(&node, unsigned).await;
            assert!(block.signature.is_none() && !block.no_owner);
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

/// A node told to run requests as their callers signs with its identity and
/// acts as nobody: a document a request that names nobody adds is signed by
/// the node and states that it has no owner. Without that, the same node
/// acts as its identity, and the document has an owner and states nothing.
#[test]
#[mantra_macros::req_test("defra.acp.vera_mode.signing")]
fn a_node_that_runs_requests_as_their_callers_signs_but_owns_nothing() {
    edge::testing::edge()
        .block_on(async {
            for as_callers in [true, false] {
                let mut builder = Node::builder()
                    .with_node_identity_did(node_identity())
                    .with_document_acp_provider(DocumentAcpProvider::new(vera()));
                if as_callers {
                    builder = builder.with_requests_as_callers();
                }
                let node = builder.build().await.unwrap();
                provision(&node).await;
                let block = first_block_of(&node, query::QueryRequest::new(UNNAMED_CREATE)).await;
                assert!(block.signature.is_some(), "a node in Vera mode signs");
                assert_eq!(
                    block.states_no_owner(),
                    as_callers,
                    "only a document added for nobody states it has no owner"
                );
                node.shutdown().await.unwrap();
            }
        })
        .unwrap();
}

/// The identity a node in Vera mode generates because it must sign is only
/// its signing key: a request that names nobody acts as no one.
#[test]
fn a_generated_signing_identity_is_nobody_s_principal() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_document_acp_provider(DocumentAcpProvider::new(vera()))
                .build()
                .await
                .unwrap();
            provision(&node).await;
            let block = first_block_of(&node, query::QueryRequest::new(UNNAMED_CREATE)).await;
            assert!(block.signature.is_some() && block.states_no_owner());
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

/// A `@dagless` document added for nobody has no block to state that it has no
/// owner, and is public all the same: also when it is deleted and added again.
#[test]
#[mantra_macros::req_test("defra.dagless.access")]
fn a_dagless_document_added_for_nobody_is_public_in_vera_mode() {
    edge::testing::edge()
        .block_on(async {
            let node = Node::builder()
                .with_node_identity_did(node_identity())
                .with_document_acp_provider(DocumentAcpProvider::new(vera()))
                .with_requests_as_callers()
                .build()
                .await
                .unwrap();
            provision(&node).await;
            let policy = node.database().get_collection("Record").unwrap().unwrap();
            let policy = policy.schema().policy.clone().unwrap().id;
            node.add_collection(&format!(
                "type Draft @dagless @policy(id: \"{policy}\", resource: \"rows\") {{ name: String }}"
            ))
            .await
            .unwrap();
            for _ in 0..2 {
                let added = node
                    .execute(r#"mutation { add_Draft(input: {name: "nobody's"}) { _docID } }"#)
                    .await;
                assert!(!added.has_errors(), "{:?}", added.errors);
                let rows = node.execute("{ Draft { name } }").await;
                assert_eq!(
                    rows.data.unwrap()["Draft"],
                    serde_json::json!([{ "name": "nobody's" }])
                );
                let deleted = node
                    .execute(r#"mutation { delete_Draft(filter: {name: {_eq: "nobody's"}}) { _docID } }"#)
                    .await;
                assert!(!deleted.has_errors(), "{:?}", deleted.errors);
                let rows = node.execute("{ Draft { name } }").await;
                assert_eq!(rows.data.unwrap()["Draft"], serde_json::json!([]));
            }
            node.shutdown().await.unwrap();
        })
        .unwrap();
}
