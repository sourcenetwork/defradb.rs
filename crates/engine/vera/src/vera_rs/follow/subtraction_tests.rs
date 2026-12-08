//! Which policies let a grant take access away.

use vera_modules::acp::relation_generations::RelationGenerations;
use vera_modules::acp::types::{
    PolicyHash, PolicyMarshalingType, PolicyNonce, PolicyRecord, RecordMetadata, SuppliedMetadata,
};
use vera_modules::acp::AcpModule;

use super::record_subtracts;

/// The record Vera stores for the policy `raw`, as JSON.
fn stored(raw: &str) -> Vec<u8> {
    let compiled = AcpModule::validate_policy_definition(raw, PolicyMarshalingType::ShortYaml)
        .expect("policy compiles");
    let relations = RelationGenerations::new(&compiled.policy).unwrap();
    serde_json::to_vec(&PolicyRecord {
        policy: compiled.policy,
        raw_policy: raw.to_owned(),
        marshal_type: PolicyMarshalingType::ShortYaml,
        nonce: PolicyNonce([0; 32]),
        policy_hash: PolicyHash(compiled.hash.0),
        relations,
        supplied_metadata: SuppliedMetadata::default(),
        last_modified: None,
        metadata: RecordMetadata {
            owner_did: "did:key:z6Mkowner".into(),
            tx_signer: "did:key:z6Mkworker".into(),
            tx_hash: vec![0; 32],
            creation_ts: vera_modules::types::Timestamp {
                seconds: 1,
                block_height: 1,
            },
        },
    })
    .unwrap()
}

/// A library whose `book` resource reads `read` and creates by `create`.
fn library(read: &str, create: &str) -> String {
    format!(
        "name: library\n\
         resources:\n  \
           - name: author\n    \
             description: who writes - and who may not\n    \
             relations:\n      \
               - name: publisher\n        types:\n          - actor\n      \
               - name: blocked\n        types:\n          - actor\n    \
             permissions:\n      \
               - name: publish\n        expr: publisher\n  \
           - name: book\n    \
             relations:\n      \
               - name: author\n        types:\n          - author\n      \
               - name: reader\n        types:\n          - actor\n      \
               - name: banned\n        types:\n          - actor\n    \
             permissions:\n      \
               - name: read\n        expr: {read}\n    \
             collection:\n      create: {create}\n"
    )
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_backup_owed_replays")]
fn a_create_rule_that_subtracts_lets_a_grant_take_access_away() {
    assert!(
        record_subtracts(&stored(&library(
            "reader",
            "author->publish - author->blocked"
        ))),
        "a `blocked` grant takes create access away"
    );
}

#[test]
fn a_permission_that_subtracts_lets_a_grant_take_access_away() {
    assert!(record_subtracts(&stored(&library(
        "reader - banned",
        "author->publish"
    ))));
}

#[test]
fn a_policy_that_subtracts_nowhere_only_gives_access_by_a_grant() {
    assert!(
        !record_subtracts(&stored(&library(
            "reader + author->publish",
            "author->publish"
        ))),
        "`->` and a doc's ` - ` are no subtraction"
    );
}

#[test]
fn a_record_that_cannot_be_read_counts_as_subtracting() {
    assert!(record_subtracts(b"not json"));
    assert!(record_subtracts(b"{}"));
}
