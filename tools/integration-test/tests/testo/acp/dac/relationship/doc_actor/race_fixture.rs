use integration_test::actions::{AddCollection, AddDACPolicy, AddDoc, NewNode, Request};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

pub(super) const ROUNDS: usize = 24;

pub(super) fn owner() -> Common {
    Common {
        identity_seed: Some(1),
        ..Default::default()
    }
}

pub(super) fn note(id: &'static str) -> TestCase {
    TestCase {
        id,
        actions: vec![
            NewNode {
                database_dir: Some(String::new()),
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: r#"
name: Readers
description: Allow readers to see a note
resources:
- name: notes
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
    types: [actor]
"#
                .into(),
                expected_data: json!({"policyID": m::nonempty_string()}),
                common: Common {
                    capture: captures([("policy", "/policyID")]),
                    ..owner()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: Text::concat([
                    r#"type Note @policy(id: ""#.into(),
                    Text::reference("policy"),
                    r#"", resource: "notes") { title: String }"#.into(),
                ]),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Note".into(),
                doc_map: Some(json!({"title": "shared note"})),
                common: Common {
                    capture: captures([("note", "/docID")]),
                    ..owner()
                },
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
}

pub(super) fn read_as_reader(expected_data: serde_json::Value) -> Request {
    Request {
        request: "{ Note { _docID title } }".into(),
        expected_data,
        common: Common {
            identity_seed: Some(2),
            ..Default::default()
        },
        ..Default::default()
    }
}
