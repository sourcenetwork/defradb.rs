//! Documents under a policy with writers and finalizers, and the actions the
//! document scenarios share.

use integration_test::actions::{AwaitJudgements, FinalizeDocument, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use serde_json::{json, Value};

pub use super::super::relationship_collection::common::{
    add, grant, note, notes, reads, revoke, Action, CLIENTS,
};

/// Notes with writers, who change their text, and finalizers, who stamp
/// them; the owner does both.
pub const POLICY: &str = r#"
name: notes
resources:
- name: note
  relations:
  - name: writer
    types:
    - actor
  - name: finalizer
    types:
    - actor
  permissions:
  - name: read
    expr: writer + finalizer
  - name: share
    expr: writer + finalizer
  - name: decrypt
    expr: writer + finalizer
  - name: update
    expr: writer
  - name: finalize
    expr: finalizer
  - name: delete
"#;

/// Identity `seed` defines the policy and `Notes`, and adds the note `text`,
/// captured as `n`.
pub fn start(seed: u64, text: &str) -> Vec<Action> {
    let mut actions = add(POLICY, "p", seed);
    actions.extend([notes("p", seed), note(seed, text, "n")]);
    actions
}

/// Identity `seed` sets the note's text to `text`.
pub fn write(seed: u64, text: &str, expected_error: Option<&str>) -> Action {
    UpdateDoc {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        doc_map: json!({ "text": text }),
        expected_error: expected_error.map(str::to_owned),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` stamps the note.
pub fn finalize(seed: u64, expected_error: Option<&str>) -> Action {
    let expected_data = match expected_error {
        Some(_) => Value::Null,
        None => json!({ "CID": m::cid() }),
    };
    FinalizeDocument {
        collection: "Notes".into(),
        doc_id: Text::reference("n"),
        expected_data,
        expected_error: expected_error.map(str::to_owned),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
    }
    .into()
}

/// Wait until every document owed a new judgement has had it.
pub fn judged() -> Action {
    AwaitJudgements::default().into()
}

/// Identity `seed` reads whether each of the note's composite commits
/// counts, the ones that do not kept and marked, expecting `expected`.
pub fn marked_history(seed: u64, expected: Value) -> Action {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("n"),
            Text::from(r#"", showVoid: true, filter: {fieldName: {_eq: "_C"}}) { void } }"#),
        ]),
        expected_data: json!({ "_commits": expected }),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Identity `seed` reads the note's history, expecting `expected`.
pub fn history(seed: u64, expected: Value) -> Action {
    Request {
        request: Text::concat([
            Text::from(r#"query { _commits(docID: ""#),
            Text::reference("n"),
            Text::from(r#"") { cid fieldName } }"#),
        ]),
        expected_data: json!({ "_commits": expected }),
        common: Common {
            identity_seed: Some(seed),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}
