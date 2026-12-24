//! Policies, actions and clients the policy store scenarios share.

use integration_test::actions::shared::KeyType;
use integration_test::actions::{
    AddDACPolicy, GetDACPolicyRevisions, NewNode, PublishDACPolicyRevision,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::ClientType;
use serde_json::{json, Value};

pub use super::super::create_gate::common::Action;

/// Policy revisions are Rust only, and the CLI has no command for them.
pub const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

/// Revision 1 of "Why revisions are checked together": a group's admins are
/// a document's admins, and they manage the group's members.
pub const FIRST: &str = r#"
name: shared
resources:
- name: doc
  relations:
  - name: admin
    types:
    - actor
  permissions:
  - name: read
    expr: admin
  - name: share
    expr: admin
  - name: decrypt
    expr: admin
  - name: finalize
  - name: update
  - name: delete
- name: group
  relations:
  - name: admin
    types:
    - actor
    - doc->admin
    manages:
    - member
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
"#;

/// Revision 2 turns it around: a document's admins are a group's members.
pub fn reversed() -> String {
    FIRST
        .replace(
            "  - name: admin\n    types:\n    - actor\n  permissions:",
            "  - name: admin\n    types:\n    - actor\n    - group->member\n  permissions:",
        )
        .replace("    - actor\n    - doc->admin\n", "    - actor\n")
}

/// Revision 2 grows the first: documents get readers.
pub fn grown() -> String {
    FIRST.replace(
        "  - name: admin\n    types:\n    - actor\n  permissions:\n  - name: read\n    expr: admin\n  - name: share\n    expr: admin\n  - name: decrypt\n    expr: admin\n  - name: finalize\n",
        "  - name: admin\n    types:\n    - actor\n  - name: reader\n    types:\n    - actor\n  permissions:\n  - name: read\n    expr: admin + reader\n  - name: share\n    expr: admin + reader\n  - name: decrypt\n    expr: admin + reader\n  - name: finalize\n",
    )
}

/// A node that signs, so an in-process request signs with its caller's key.
pub fn signing_node() -> Action {
    NewNode {
        enable_signing: true,
        key_type: Some(KeyType::Secp256k1),
        ..Default::default()
    }
    .into()
}

/// Identity `seed` adds `policy`, capturing its ID as `name` and its genesis
/// as `<name>_genesis`.
pub fn add(policy: &str, name: &str, seed: u64) -> Vec<Action> {
    vec![
        AddDACPolicy {
            policy: policy.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(seed),
                capture: captures([(name, "/policyID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        GetDACPolicyRevisions {
            policy_id: Text::reference(name),
            expected_data: json!({ "revisions": [{
                "PolicyID": m::r(name),
                "CID": m::cid(),
                "Owner": m::nonempty_string(),
                "State": "current",
            }] }),
            common: Common {
                identity_seed: Some(seed),
                capture: captures([(&format!("{name}_genesis"), "/revisions/0/CID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// Identity `seed` publishes `policy` as a revision of the policy captured as
/// `policy_ref`, following the revision captured as `follows` or the current
/// one; it expects `expected`, and captures the revision's CID as `capture`.
pub fn publish(
    policy_ref: &str,
    follows: Option<&str>,
    policy: &str,
    seed: u64,
    expected: Result<Value, &str>,
    capture: Option<&str>,
) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(data) => (data, None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    PublishDACPolicyRevision {
        policy_id: Text::reference(policy_ref),
        follows: follows.map(Text::reference),
        policy: policy.into(),
        expected_data,
        expected_error,
        common: Common {
            identity_seed: Some(seed),
            capture: capture
                .map(|name| captures([(name, "/CID")]))
                .unwrap_or_default(),
            ..Default::default()
        },
    }
    .into()
}

/// The revisions of the policy captured as `policy_ref`.
pub fn revisions(policy_ref: &str, expected: Value) -> Action {
    GetDACPolicyRevisions {
        policy_id: Text::reference(policy_ref),
        expected_data: json!({ "revisions": expected }),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}
