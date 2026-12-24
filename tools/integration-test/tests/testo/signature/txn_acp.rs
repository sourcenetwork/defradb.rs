//! Signature verification inside a transaction decides document access at the
//! transaction's view: a document the transaction created is registered there,
//! and a collection the transaction created is known there, before it commits.

use integration_test::actions::shared::KeyType;
use integration_test::actions::{
    AddCollection, AddDACPolicy, AddDoc, NewNode, Request, TxnBegin, TxnDiscard,
    VerifyBlockSignature,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

const POLICY: &str = r#"
name: test
description: a test policy which marks a collection in a database as a resource

resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: share
    expr: reader
  - name: decrypt
    expr: reader
  - name: finalize
  - name: update
  - name: delete

  relations:
  - name: reader
    types:
    - actor

  - name: admin
    manages:
    - reader
    types:
    - actor
"#;

#[test]
#[mantra_macros::req_test("defra.txn.verify-signature.view")]
fn an_anonymous_caller_cannot_verify_a_block_the_txn_created() {
    // The trusted host shares the transaction ID, not the caller's identity.
    // Identity 1's staged document is not public: an ACP check outside the
    // transaction would find no registration and let the anonymous caller in.
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                enable_signing: true,
                key_type: Some(KeyType::Secp256k1),
                embedder_transactions: true,
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    Text::from("type Users @policy(id: \""),
                    Text::reference("policy"),
                    Text::from("\", resource: \"users\") { name: String age: Int }"),
                ]),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            AddDoc {
                txn: Some(0),
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 21, "name": "John" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: r#"query ($docID: [ID!]) { _commits(docID: $docID, filter: {fieldName: {_eq: "_C"}}) { cid } }"#.into(),
                variables: Some(json!({ "docID": [m::r("doc")] })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("head", "/data/_commits/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            VerifyBlockSignature {
                txn: Some(0),
                signer_seed: Some(1),
                cid: Text::reference("head"),
                expected_error: Some("missing permission".into()),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.txn.verify-signature.view")]
fn an_anonymous_caller_cannot_verify_a_block_of_a_collection_the_txn_created() {
    // The protected collection is created in the transaction too, so only the
    // transaction knows it before commit: a collection lookup outside the
    // transaction finds none and would skip the ACP check.
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            NewNode {
                enable_signing: true,
                key_type: Some(KeyType::Secp256k1),
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin {
                ..Default::default()
            }
            .into(),
            AddCollection {
                txn: Some(0),
                sdl: Text::concat([
                    Text::from("type Users @policy(id: \""),
                    Text::reference("policy"),
                    Text::from("\", resource: \"users\") { name: String age: Int }"),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                txn: Some(0),
                collection: "Users".into(),
                doc_map: Some(json!({ "age": 21, "name": "John" })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("doc", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                txn: Some(0),
                request: r#"query ($docID: [ID!]) { _commits(docID: $docID, filter: {fieldName: {_eq: "_C"}}) { cid } }"#.into(),
                variables: Some(json!({ "docID": [m::r("doc")] })),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("head", "/data/_commits/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            VerifyBlockSignature {
                txn: Some(0),
                signer_seed: Some(1),
                cid: Text::reference("head"),
                expected_error: Some("missing permission".into()),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
