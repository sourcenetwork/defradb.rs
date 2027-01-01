//! A caller granted a relation does by another spelling of a DocID
//! (`defra.acp.doc_id_spelling`) what it does by the canonical one.

use integration_test::actions::AddDACActorRelationship;
use integration_test::scenario::{Common, DocIdSpelling, Text};
use serde_json::json;

use super::doc_id_spelling::{
    begin, commit, delete, delete_doc, deleted, naming_all, save, update, update_doc, updated,
    with_a_document_per_spelling, with_john, IN_PROCESS,
};
use super::guarded::{ask, ask_in, run, sees, Action, CLIENTS, OWNER};

/// Granted `reader`, `updater` and `deleter` on the owner's documents.
const EDITOR: u64 = 3;

fn grant(doc: &str, seed: u64, relation: &str) -> Action {
    AddDACActorRelationship {
        collection: "Users".into(),
        doc_id: Text::reference(doc),
        relation: relation.into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "existedAlready": false }),
        common: Common {
            identity_seed: Some(OWNER),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// [`EDITOR`] holds every relation on `doc` that a write takes.
fn editing(doc: &str) -> [Action; 3] {
    ["reader", "updater", "deleter"].map(|relation| grant(doc, EDITOR, relation))
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_granted_actor_writes_in_every_spelling() {
    let mut actions = with_a_document_per_spelling();
    for index in 0..DocIdSpelling::ALL.len() {
        actions.extend(editing(&format!("doc{index}")));
    }
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let doc = format!("doc{index}");
        let request = update(spelling, &doc, 40);
        actions.push(ask(Some(EDITOR), request, updated(&doc, 40)));
        actions.push(update_doc(Some(EDITOR), spelling, &doc, 41, None));
        actions.push(begin(Some(EDITOR)));
        let request = update(spelling, &doc, 42);
        actions.push(ask_in(
            Some(index),
            Some(EDITOR),
            request,
            updated(&doc, 42),
        ));
        actions.push(commit(index, Some(EDITOR)));
        actions.push(ask(
            Some(OWNER),
            Text::concat([
                r#"query { Users(docID: ""#.into(),
                Text::reference(&doc),
                r#"") { age } }"#.into(),
            ]),
            json!({ "Users": [{ "age": 42 }] }),
        ));
    }
    let [capitals, unhyphenated, braced, urn, other_base] = DocIdSpelling::ALL;
    let request = delete(capitals, "doc0");
    actions.push(ask(Some(EDITOR), request, deleted("doc0")));
    actions.push(delete_doc(Some(EDITOR), unhyphenated, "doc1", None));
    let txn = DocIdSpelling::ALL.len();
    actions.push(begin(Some(EDITOR)));
    let request = delete(braced, "doc2");
    actions.push(ask_in(Some(txn), Some(EDITOR), request, deleted("doc2")));
    actions.push(commit(txn, Some(EDITOR)));
    actions.push(ask(
        Some(EDITOR),
        naming_all(
            "mutation { delete_Users(docIDs: ",
            &[(urn, "doc3"), (other_base, "doc4")],
            ") { age } }",
        ),
        json!({ "delete_Users": [{ "age": 42 }, { "age": 42 }] }),
    ));
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_granted_actor_saves_in_every_spelling() {
    let mut actions = with_john();
    actions.extend(editing("doc"));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let age = 30 + index;
        let saved = json!({ "docIDs": [integration_test::m::r("doc")] });
        actions.push(save(Some(EDITOR), spelling, age, saved, None));
        actions.push(sees(OWNER, json!([{ "name": "John", "age": age }])));
    }
    run(integration_test::scenario_id!(), IN_PROCESS, actions);
}
