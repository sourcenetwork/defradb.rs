//! Policies and actions the relationship collection scenarios share.

use integration_test::actions::{
    AddCollection, AddDACActorRelationship, AddDoc, BumpCollection, DeleteDACActorRelationship,
    GetRelationshipOperations, Request,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::ClientType;
use serde_json::{json, Value};

pub use super::super::create_gate::common::{sdl, Action};
pub use super::super::policy_store::common::{add, publish, signing_node};

/// The log and bumps are Rust only, and the CLI has no command for them.
pub const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

/// Documents with readers, and admins who manage the readers.
pub const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: admin
    manages:
    - reader
    types:
    - actor
  - name: reader
    types:
    - actor
  permissions:
  - name: read
    expr: reader + admin
  - name: share
    expr: reader + admin
  - name: decrypt
    expr: reader + admin
  - name: finalize
  - name: update
  - name: delete
"#;

/// The policy grown by a revision: notes get viewers, who read too.
pub fn with_viewers() -> String {
    POLICY
        .replace(
            "  - name: reader\n    types:\n    - actor\n",
            "  - name: reader\n    types:\n    - actor\n  - name: viewer\n    types:\n    - actor\n",
        )
        .replace("expr: reader + admin", "expr: reader + admin + viewer")
}

/// Identity `seed` defines `Notes` under the policy captured as `policy`.
pub fn notes(policy: &str, seed: u64) -> Action {
    AddCollection {
        sdl: sdl(
            &format!(
                r#"type Notes @policy(id: "{{{policy}}}", resource: "note") {{ text: String }}"#
            ),
            &[policy],
        ),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` adds a note, captured as `name`.
pub fn note(seed: u64, text: &str, name: &str) -> Action {
    AddDoc {
        collection: "Notes".into(),
        doc_map: Some(json!({ "text": text })),
        common: Common {
            identity_seed: Some(seed),
            capture: captures([(name, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` grants `relation` on the note captured as `doc` to `target`.
pub fn grant(
    seed: u64,
    doc: &str,
    relation: &str,
    target: u64,
    expected: Result<bool, &str>,
) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(existed) => (json!({ "existedAlready": existed }), None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    AddDACActorRelationship {
        target_identity_seed: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_data,
        expected_error,
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` revokes `relation` on the note captured as `doc` from `target`.
pub fn revoke(seed: u64, doc: &str, relation: &str, target: u64, found: bool) -> Action {
    DeleteDACActorRelationship {
        target_identity_seed: Some(target),
        collection: "Notes".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        expected_data: json!({ "recordFound": found }),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` reads the notes, expecting `texts`.
pub fn reads(seed: u64, texts: &[&str]) -> Action {
    let notes: Vec<Value> = texts.iter().map(|text| json!({ "text": text })).collect();
    Request {
        request: "query { Notes { text } }".into(),
        expected_data: json!({ "Notes": notes }),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The operations of the policy captured as `policy`, matched against `expected`.
pub fn operations(policy: &str, expected: Value) -> Action {
    GetRelationshipOperations {
        policy_id: Text::reference(policy),
        expected_data: json!({ "operations": expected }),
        common: Common {
            identity_seed: Some(1),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` bumps `Notes` to the revision captured as `revision`, or
/// the current one.
pub fn bump(seed: u64, revision: Option<&str>, expected: Result<Value, &str>) -> Action {
    let (expected_data, expected_error) = match expected {
        Ok(data) => (data, None),
        Err(error) => (Value::Null, Some(error.to_owned())),
    };
    BumpCollection {
        collection: "Notes".into(),
        revision: revision.map(Text::reference),
        expected_data,
        expected_error,
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
    }
    .into()
}
