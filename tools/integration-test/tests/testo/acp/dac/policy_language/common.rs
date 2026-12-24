//! Policies for the policy language scenarios, and the actions they share.

use integration_test::actions::{AddDACActorRelationship, AddDACPolicy, Request};
use integration_test::scenario::{Common, Text};
use integration_test::ClientType;
use serde_json::json;

use super::super::create_gate::common::Action;

/// The clients that run these scenarios. Go has none of these rules.
pub const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// A note with managers, writers, readers and finalizers.
pub const NOTE: &str = r#"
name: notes
resources:
- name: group
  relations:
  - name: member
    types:
    - actor
  permissions:
  - name: read
  - name: share
  - name: decrypt
  - name: finalize
  - name: update
  - name: delete
- name: note
  relations:
  - name: admin
    types:
    - actor
    manages:
    - writer
    - reader
  - name: writer
    types:
    - actor
    - group->member
  - name: reader
    types:
    - actor
    - group->member
  - name: finalizer
    types:
    - actor
  permissions:
  - name: read
    expr: reader + admin
  - name: share
    expr: reader + admin
  - name: decrypt
    expr: reader + admin
  - name: update
    expr: writer + admin
  - name: delete
  - name: finalize
    expr: finalizer
"#;

/// Identity 1 adds `policy`, expecting the refusal to contain `error`.
pub fn refused(policy: &str, error: &str) -> Action {
    AddDACPolicy {
        policy: policy.into(),
        expected_error: Some(format!("invalid policy: {error}")),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The note's owner, identity 1, grants `relation` on `doc` to identity
/// `seed`.
pub fn grant(collection: &str, doc: &str, relation: &str, seed: u64) -> Action {
    AddDACActorRelationship {
        collection: collection.into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "existedAlready": false }),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// `query` as identity `seed`, expecting `expected`.
pub fn query_as(seed: u64, query: &str, expected: serde_json::Value) -> Action {
    Request {
        request: query.into(),
        expected_data: expected,
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}
