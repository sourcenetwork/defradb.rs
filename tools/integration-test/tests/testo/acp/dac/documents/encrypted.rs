//! An encrypted field of a document under a policy is opened with the key
//! the node holds when the document is rebuilt, and keeps its value.

use integration_test::actions::AddDoc;
use integration_test::scenario::{captures, Common};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::common::{add, grant, judged, notes, reads, revoke, write, CLIENTS, POLICY};

#[test]
#[mantra_macros::req_test("defra.acp.documents.encrypted_rebuild")]
fn an_encrypted_field_keeps_its_value_when_the_document_is_judged_again() {
    let mut actions = add(POLICY, "p", 1);
    actions.extend([
        notes("p", 1),
        AddDoc {
            collection: "Notes".into(),
            doc_map: Some(json!({ "text": "draft" })),
            encrypted_fields: Some(vec!["text".into()]),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("n", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        grant(1, "n", "writer", 2, Ok(false)),
        write(2, "first", None),
        reads(1, &["first"]),
        revoke(1, "n", "writer", 2, true),
        judged(),
        reads(1, &["draft"]),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
