//! A DocID written another way (`defra.acp.doc_id_spelling`) names the same
//! document, and access to it is decided as that document's.

use integration_test::actions::{
    AddDACActorRelationship, AddDoc, AddNACActorRelationship, Close, DeleteDoc, NewNode,
    ObserveDocumentAccess, Request, SaveDocs, Start, TxnBegin, TxnCommit, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{
    captures, identity::NODE_IDENTITY_BASE, Common, DocIdSpelling, Text,
};
use integration_test::ClientType;
use serde_json::{json, Value};

use super::create_gate::common::{add_policy, LIBRARY};
use super::guarded::{
    add, ask, ask_in, collection, refused, run, sees, users, Action, CLIENTS, OWNER, STRANGER,
};

/// The callers that hold nothing on the owner's documents.
const OUTSIDERS: [Option<u64>; 2] = [Some(STRANGER), None];

/// The node calls that have no HTTP route.
pub(super) const IN_PROCESS: &[ClientType] = &[ClientType::InProcess];

const REFUSED: &str = "document not found or not authorized to access";

/// `doc`'s ID written as `spelling`.
pub(super) fn spelled(spelling: DocIdSpelling, doc: &str) -> Text {
    Text::spelled(spelling, Text::reference(doc))
}

/// `before`, `doc`'s ID written as `spelling`, then `after`.
fn naming(before: &str, spelling: DocIdSpelling, doc: &str, after: &str) -> Text {
    Text::concat([before.into(), spelled(spelling, doc), after.into()])
}

pub(super) fn update(spelling: DocIdSpelling, doc: &str, age: usize) -> Text {
    naming(
        r#"mutation { update_Users(docID: ""#,
        spelling,
        doc,
        &format!(r#"", input: {{age: {age}}}) {{ _docID age }} }}"#),
    )
}

pub(super) fn delete(spelling: DocIdSpelling, doc: &str) -> Text {
    naming(
        r#"mutation { delete_Users(docID: ""#,
        spelling,
        doc,
        r#"") { _docID } }"#,
    )
}

pub(super) fn updated(doc: &str, age: usize) -> Value {
    json!({ "update_Users": [{ "_docID": m::r(doc), "age": age }] })
}

pub(super) fn deleted(doc: &str) -> Value {
    json!({ "delete_Users": [{ "_docID": m::r(doc) }] })
}

fn nothing_updated() -> Value {
    json!({ "update_Users": [] })
}

fn nothing_deleted() -> Value {
    json!({ "delete_Users": [] })
}

pub(super) fn john() -> Value {
    json!([{ "name": "John", "age": 21 }])
}

/// The owner's `John`, captured as `doc`.
pub(super) fn with_john() -> Vec<Action> {
    let mut actions = users();
    actions.push(add(
        "Users",
        OWNER,
        "doc",
        json!({ "name": "John", "age": 21 }),
    ));
    actions
}

/// One document of the owner's for each spelling, captured as `doc0` on.
pub(super) fn with_a_document_per_spelling() -> Vec<Action> {
    let mut actions = users();
    for index in 0..DocIdSpelling::ALL.len() {
        actions.push(add(
            "Users",
            OWNER,
            &format!("doc{index}"),
            json!({ "name": format!("user{index}"), "age": index }),
        ));
    }
    actions
}

/// Every document [`with_a_document_per_spelling`] added.
fn every_document() -> Value {
    DocIdSpelling::ALL
        .iter()
        .enumerate()
        .map(|(index, _)| json!({ "name": format!("user{index}"), "age": index }))
        .collect()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn update_in_every_spelling_is_decided_as_the_document() {
    let mut actions = with_john();
    for spelling in DocIdSpelling::ALL {
        for outsider in OUTSIDERS {
            actions.push(ask(
                outsider,
                update(spelling, "doc", 99),
                nothing_updated(),
            ));
        }
    }
    // A list of spellings is read the same way.
    let both = Text::concat([
        r#"mutation { update_Users(docID: [""#.into(),
        spelled(DocIdSpelling::Braced, "doc"),
        r#"", ""#.into(),
        spelled(DocIdSpelling::Urn, "doc"),
        r#""], input: {age: 99}) { _docID } }"#.into(),
    ]);
    actions.push(ask(Some(STRANGER), both, nothing_updated()));
    actions.push(sees(OWNER, john()));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let age = 30 + index;
        actions.push(ask(
            Some(OWNER),
            update(spelling, "doc", age),
            updated("doc", age),
        ));
        actions.push(sees(OWNER, json!([{ "name": "John", "age": age }])));
    }
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn delete_in_every_spelling_is_decided_as_the_document() {
    let mut actions = with_a_document_per_spelling();
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        for outsider in OUTSIDERS {
            let request = delete(spelling, &format!("doc{index}"));
            actions.push(ask(outsider, request, nothing_deleted()));
        }
    }
    actions.push(sees(OWNER, every_document()));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let doc = format!("doc{index}");
        actions.push(ask(Some(OWNER), delete(spelling, &doc), deleted(&doc)));
    }
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

/// `document.saveMany` of `doc` named as `spelling`, setting its age.
pub(super) fn save(
    seed: Option<u64>,
    spelling: DocIdSpelling,
    age: usize,
    expected: Value,
    error: Option<&str>,
) -> Action {
    SaveDocs {
        collection: "Users".into(),
        docs: vec![json!({ "_docID": spelled(spelling, "doc"), "age": age })],
        expected_data: expected,
        expected_error: error.map(Into::into),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_save_in_every_spelling_is_decided_as_the_document() {
    let mut actions = with_john();
    for spelling in DocIdSpelling::ALL {
        for outsider in OUTSIDERS {
            actions.push(save(outsider, spelling, 99, Value::Null, Some(REFUSED)));
        }
    }
    // A GraphQL upsert has no `docID` argument; its `_docID` filter compares
    // text, so a spelling leaves the document alone.
    let by_filter = naming(
        r#"mutation { upsert_Users(filter: {_docID: {_eq: ""#,
        DocIdSpelling::Braced,
        "doc",
        r#""}}, add: {name: "Mallory"}, update: {age: 99}) { _docID } }"#,
    );
    actions.push(ask(Some(STRANGER), by_filter, Value::Null));
    actions.push(sees(OWNER, john()));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let age = 30 + index;
        let saved = json!({ "docIDs": [m::r("doc")] });
        actions.push(save(Some(OWNER), spelling, age, saved, None));
        actions.push(sees(OWNER, json!([{ "name": "John", "age": age }])));
    }
    run(integration_test::scenario_id!(), IN_PROCESS, actions);
}

pub(super) fn update_doc(
    seed: Option<u64>,
    spelling: DocIdSpelling,
    doc: &str,
    age: usize,
    error: Option<&str>,
) -> Action {
    UpdateDoc {
        collection: "Users".into(),
        doc_id: spelled(spelling, doc),
        doc_map: json!({ "age": age }),
        expected_error: error.map(Into::into),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

pub(super) fn delete_doc(
    seed: Option<u64>,
    spelling: DocIdSpelling,
    doc: &str,
    error: Option<&str>,
) -> Action {
    DeleteDoc {
        collection: "Users".into(),
        doc_id: spelled(spelling, doc),
        expected_error: error.map(Into::into),
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn the_document_api_in_every_spelling_is_decided_as_the_document() {
    let mut actions = with_a_document_per_spelling();
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let doc = format!("doc{index}");
        for outsider in OUTSIDERS {
            actions.push(update_doc(outsider, spelling, &doc, 99, Some(REFUSED)));
            actions.push(delete_doc(outsider, spelling, &doc, Some(REFUSED)));
        }
    }
    actions.push(sees(OWNER, every_document()));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let doc = format!("doc{index}");
        actions.push(update_doc(Some(OWNER), spelling, &doc, 40, None));
        actions.push(ask(
            Some(OWNER),
            Text::concat([
                r#"query { Users(docID: ""#.into(),
                Text::reference(&doc),
                r#"") { age } }"#.into(),
            ]),
            json!({ "Users": [{ "age": 40 }] }),
        ));
        actions.push(delete_doc(Some(OWNER), spelling, &doc, None));
    }
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

pub(super) fn begin(seed: Option<u64>) -> Action {
    TxnBegin {
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Commits `txn` as `seed`, who began it.
pub(super) fn commit(txn: usize, seed: Option<u64>) -> Action {
    TxnCommit {
        txn,
        common: Common {
            identity_seed: seed,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_write_in_a_transaction_in_every_spelling_is_decided_as_the_document() {
    let mut actions = with_john();
    for (txn, outsider) in OUTSIDERS.into_iter().enumerate() {
        actions.push(begin(outsider));
        for spelling in DocIdSpelling::ALL {
            let request = update(spelling, "doc", 99);
            actions.push(ask_in(Some(txn), outsider, request, nothing_updated()));
            let request = delete(spelling, "doc");
            actions.push(ask_in(Some(txn), outsider, request, nothing_deleted()));
        }
        actions.push(commit(txn, outsider));
        actions.push(sees(OWNER, john()));
    }
    let txn = OUTSIDERS.len();
    actions.push(begin(Some(OWNER)));
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let request = update(spelling, "doc", 30 + index);
        actions.push(ask_in(
            Some(txn),
            Some(OWNER),
            request,
            updated("doc", 30 + index),
        ));
    }
    actions.push(ask_in(
        Some(txn),
        Some(OWNER),
        delete(DocIdSpelling::OtherBase, "doc"),
        deleted("doc"),
    ));
    actions.push(commit(txn, Some(OWNER)));
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.document_access")]
fn observing_a_spelled_document_answers_for_the_document() {
    let observe = |actor_seed: u64, doc: &str, answer: &str| -> Action {
        let mut doc_ids = vec![Text::reference(doc)];
        doc_ids.extend(DocIdSpelling::ALL.map(|spelling| spelled(spelling, doc)));
        let expected_data = json!(vec![answer; doc_ids.len()]);
        ObserveDocumentAccess {
            collection: "Users".into(),
            doc_ids,
            actor_seed,
            expected_data,
            ..Default::default()
        }
        .into()
    };
    // Observation answers only on a node that enforces node access, whose
    // owner is told what exists and still reads only its own documents.
    let node_owner = NODE_IDENTITY_BASE + 2;
    let mut actions = vec![NewNode {
        database_dir: Some("".into()),
        ..Default::default()
    }
    .into()];
    actions.extend(with_john());
    actions.extend([
        add(
            "Users",
            node_owner,
            "own",
            json!({ "name": "Own", "age": 1 }),
        ),
        add(
            "Users",
            OWNER,
            "shared",
            json!({ "name": "Shared", "age": 2 }),
        ),
        AddDACActorRelationship {
            collection: "Users".into(),
            doc_id: Text::reference("shared"),
            relation: "reader".into(),
            target_identity_seed: Some(node_owner),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            node_identity_seed: Some(2),
            enable_signing: Some(true),
            common: Common {
                identity_seed: Some(node_owner),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        // An actor that may not read is not told whether the document exists.
        observe(STRANGER, "doc", "Unknown"),
        observe(node_owner, "doc", "Denied"),
        observe(node_owner, "own", "Visible"),
        // A granted reader, named by another's document.
        observe(node_owner, "shared", "Visible"),
    ]);
    run(integration_test::scenario_id!(), IN_PROCESS, actions);
}

/// `Book` relates to a dagless `Note` under the policy.
const SHELF: &str = r#"
    type Note @dagless @policy(id: "{policy}", resource: "users") {
        secret: String
    }
    type Book {
        title: String
        note: Note
    }
"#;

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.relation_value")]
fn a_spelled_relation_value_is_read_under_the_documents_access() {
    const READER: u64 = 3;
    let mut actions = users();
    actions.push(collection(SHELF));
    actions.push(add("Note", OWNER, "note", json!({ "secret": "s3cret" })));
    actions.push(
        AddDACActorRelationship {
            collection: "Note".into(),
            doc_id: Text::reference("note"),
            relation: "reader".into(),
            target_identity_seed: Some(READER),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let title = format!("book{index}");
        let cid = format!("cid{index}");
        actions.push(
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({ "title": title, "_noteID": spelled(spelling, "note") })),
                common: Common {
                    identity_seed: Some(STRANGER),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        actions.push(
            Request {
                request: format!(
                    r#"query {{ Book(filter: {{title: {{_eq: "{title}"}}}}) {{ _version {{ cid }} }} }}"#
                )
                .into(),
                common: Common {
                    capture: captures([(cid.as_str(), "/data/Book/0/_version/0/cid")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
        );
        let at_commit = || {
            Text::concat([
                r#"query { Book(cid: ""#.into(),
                Text::reference(&cid),
                r#"") { title note { secret } } }"#.into(),
            ])
        };
        actions.push(ask(
            Some(STRANGER),
            at_commit(),
            json!({ "Book": [{ "title": title, "note": null }] }),
        ));
        for reader in [OWNER, READER] {
            actions.push(ask(
                Some(reader),
                at_commit(),
                json!({ "Book": [{ "title": title, "note": { "secret": "s3cret" } }] }),
            ));
        }
    }
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

/// `create` of a `Book` is gated on publishing for the author it names.
const BOUND: &str = r#"
    type Book @governed(root: "root-a") @policy(id: "{policy}", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
    type Author @policy(id: "{policy}", resource: "author") {
        name: String
    }
"#;

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.relation_value")]
fn a_create_under_a_spelled_relation_value_is_decided_over_the_document() {
    const PUBLISHER: u64 = 2;
    const OTHER: u64 = 3;
    let mut actions = vec![
        add_policy(LIBRARY, "policy"),
        collection(BOUND),
        add("Author", OWNER, "mike", json!({ "name": "Mike" })),
        AddDACActorRelationship {
            collection: "Author".into(),
            doc_id: Text::reference("mike"),
            relation: "publisher".into(),
            target_identity_seed: Some(PUBLISHER),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    let create = |title: &str, spelling: DocIdSpelling| {
        naming(
            &format!(r#"mutation {{ add_Book(input: {{title: "{title}", author: ""#),
            spelling,
            "mike",
            r#""}) { title } }"#,
        )
    };
    let mut titles = Vec::new();
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        let title = format!("Dune {index}");
        actions.push(refused(
            None,
            Some(OTHER),
            create(&title, spelling),
            "not authorized to create document ",
        ));
        actions.push(ask(
            Some(PUBLISHER),
            create(&title, spelling),
            json!({ "add_Book": [{ "title": title }] }),
        ));
        titles.push(json!({ "title": title }));
        // The author's owner may publish for it too.
        let owned = format!("{title} by its owner");
        actions.push(ask(
            Some(OWNER),
            create(&owned, spelling),
            json!({ "add_Book": [{ "title": owned }] }),
        ));
        titles.push(json!({ "title": owned }));
    }
    // Each book is registered with its author, so the publisher reads it.
    actions.push(ask(
        Some(PUBLISHER),
        "query { Book { title } }",
        json!({ "Book": m::unordered(json!(titles)) }),
    ));
    actions.push(ask(
        Some(OTHER),
        "query { Book { title } }",
        json!({ "Book": [] }),
    ));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

/// `before`, each of `named` written as its spelling, as a list, then `after`.
pub(super) fn naming_all(before: &str, named: &[(DocIdSpelling, &str)], after: &str) -> Text {
    let mut parts = vec![Text::from(before), r#"[""#.into()];
    for (index, (spelling, doc)) in named.iter().enumerate() {
        if index > 0 {
            parts.push(r#"", ""#.into());
        }
        parts.push(spelled(*spelling, doc));
    }
    parts.extend([r#""]"#.into(), after.into()]);
    Text::concat(parts)
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_list_of_spelled_doc_ids_names_its_documents() {
    let mut actions = with_a_document_per_spelling();
    let named = [
        (DocIdSpelling::Braced, "doc0"),
        (DocIdSpelling::Urn, "doc1"),
    ];
    let update = || {
        naming_all(
            "mutation { update_Users(docIDs: ",
            &named,
            ", input: {age: 50}) { name age } }",
        )
    };
    let delete = || naming_all("mutation { delete_Users(docIDs: ", &named, ") { name } }");
    for outsider in OUTSIDERS {
        actions.push(ask(outsider, update(), nothing_updated()));
        actions.push(ask(outsider, delete(), nothing_deleted()));
    }
    actions.push(sees(OWNER, every_document()));
    let updated = json!([{ "name": "user0", "age": 50 }, { "name": "user1", "age": 50 }]);
    actions.push(ask(
        Some(OWNER),
        update(),
        json!({ "update_Users": m::unordered(updated) }),
    ));
    let gone = json!([{ "name": "user0" }, { "name": "user1" }]);
    actions.push(ask(
        Some(OWNER),
        delete(),
        json!({ "delete_Users": m::unordered(gone) }),
    ));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn a_document_listed_in_two_spellings_is_listed_twice() {
    let mut actions = with_john();
    let twice = [
        (DocIdSpelling::Capitals, "doc"),
        (DocIdSpelling::Urn, "doc"),
    ];
    let canonical_twice = Text::concat([
        r#"mutation { update_Users(docID: [""#.into(),
        Text::reference("doc"),
        r#"", ""#.into(),
        Text::reference("doc"),
        r#""], input: {age: 40}) { age } }"#.into(),
    ]);
    // The answer is the one the canonical DocID listed twice gets.
    let answer = json!({ "update_Users": [{ "age": 40 }, { "age": 40 }] });
    actions.push(ask(Some(OWNER), canonical_twice, answer.clone()));
    actions.push(ask(
        Some(STRANGER),
        naming_all(
            "mutation { update_Users(docID: ",
            &twice,
            ", input: {age: 99}) { age } }",
        ),
        nothing_updated(),
    ));
    actions.push(ask(
        Some(OWNER),
        naming_all(
            "mutation { update_Users(docID: ",
            &twice,
            ", input: {age: 40}) { age } }",
        ),
        answer,
    ));
    actions.push(sees(OWNER, json!([{ "name": "John", "age": 40 }])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.write")]
fn text_that_is_no_doc_id_is_answered_as_no_document() {
    let mut actions = with_john();
    for caller in [Some(OWNER), Some(STRANGER), None] {
        actions.push(ask(
            caller,
            r#"mutation { update_Users(docID: "Bae-John", input: {age: 99}) { age } }"#,
            nothing_updated(),
        ));
        actions.push(ask(
            caller,
            r#"mutation { delete_Users(docID: "Bae-John") { _docID } }"#,
            nothing_deleted(),
        ));
        let common = || Common {
            identity_seed: caller,
            ..Default::default()
        };
        actions.push(
            UpdateDoc {
                collection: "Users".into(),
                doc_id: "Bae-John".into(),
                doc_map: json!({ "age": 99 }),
                expected_error: Some(REFUSED.into()),
                common: common(),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(sees(OWNER, john()));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.truncate")]
fn a_truncate_by_a_spelling_removes_that_document_under_node_access() {
    /// Granted the node's `admin` relation.
    const ADMIN: u64 = 3;
    let truncate = |spelling: DocIdSpelling, doc: &str| {
        naming(
            r#"mutation { truncate_Users(docID: ""#,
            spelling,
            doc,
            r#"") }"#,
        )
    };
    let mut actions = vec![NewNode {
        database_dir: Some("".into()),
        ..Default::default()
    }
    .into()];
    actions.extend(with_a_document_per_spelling());
    actions.extend([
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: Common {
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ]);
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        for outsider in OUTSIDERS {
            actions.push(refused(
                None,
                outsider,
                truncate(spelling, &format!("doc{index}")),
                "not authorized to perform operation",
            ));
        }
    }
    actions.push(sees(OWNER, every_document()));
    actions.push(
        AddNACActorRelationship {
            relation: "admin".into(),
            target_identity_seed: Some(ADMIN),
            expected_data: json!({ "existedAlready": false }),
            common: Common {
                identity_seed: Some(OWNER),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    );
    for (index, spelling) in DocIdSpelling::ALL.into_iter().enumerate() {
        // The node's admin truncates every other one, the owner the rest.
        let caller = if index % 2 == 0 { ADMIN } else { OWNER };
        actions.push(ask(
            Some(caller),
            truncate(spelling, &format!("doc{index}")),
            json!({ "truncate_Users": true }),
        ));
    }
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}
