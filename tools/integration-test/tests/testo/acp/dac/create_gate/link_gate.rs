//! Moving a document of a gated collection to another object after its create,
//! through the relationship API and through the field that binds the relation,
//! under the local ACP.

use integration_test::actions::{
    AddDACActorRelationship, AddDoc, DeleteDACActorRelationship, Request, TxnBegin, TxnCommit,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

use super::common::{add_collection, add_policy, sdl, Action, CLIENTS, LIBRARY};

const BOUND: &str = r#"
    type Book @governed(root: "root-a") @policy(id: "{library}", resource: "book") {
        title: String
        author: Author @immutable @policy(relation: "author")
    }
    type Author @policy(id: "{library}", resource: "author") {
        name: String
        written: [Book]
    }
"#;

const OWNER: u64 = 1;
const WRITER: u64 = 2;
const STRANGER: u64 = 3;

const REFUSED: &str = "through relation 'author': its collection's create requires \
                       'author->publish'";
const UNCHANGED: &str = "immutable field '_authorID' cannot be changed";

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

fn add_author(name: &str, capture: &str) -> Action {
    AddDoc {
        collection: "Author".into(),
        doc_map: Some(json!({ "name": name })),
        common: Common {
            identity_seed: Some(OWNER),
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn publisher(author: &str, seed: u64) -> Action {
    AddDACActorRelationship {
        collection: "Author".into(),
        doc_id: Text::reference(author),
        relation: "publisher".into(),
        target_identity_seed: Some(seed),
        expected_data: json!({ "existedAlready": false }),
        common: as_seed(OWNER),
        ..Default::default()
    }
    .into()
}

/// The authors Mike, whom the writer publishes, and Ann, whom the stranger
/// does.
fn library(policy: &str) -> Vec<Action> {
    vec![
        add_policy(policy, "library"),
        add_collection(BOUND, &["library"], None),
        add_author("Mike", "mike"),
        add_author("Ann", "ann"),
        publisher("mike", WRITER),
        publisher("ann", STRANGER),
    ]
}

fn mutation(
    template: &str,
    names: &[&str],
    capture: Option<(&str, &str)>,
    txn: Option<usize>,
) -> Action {
    Request {
        request: sdl(template, names),
        txn,
        common: Common {
            identity_seed: Some(WRITER),
            capture: capture.map(|pair| captures([pair])).unwrap_or_default(),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn add_dune() -> Action {
    mutation(
        r#"mutation { add_Book(input: {title: "Dune", author: "{mike}"}) { _docID } }"#,
        &["mike"],
        Some(("dune", "/data/add_Book/0/_docID")),
        None,
    )
}

fn refused(template: &str, names: &[&str], error: &str) -> Action {
    Request {
        request: sdl(template, names),
        expected_error: Some(error.into()),
        common: as_seed(WRITER),
        ..Default::default()
    }
    .into()
}

fn link(author: Text, txn: Option<usize>, error: Option<&str>) -> Action {
    AddDACActorRelationship {
        collection: "Book".into(),
        doc_id: Text::reference("dune"),
        relation: "author".into(),
        target_actor: Some(Text::concat([Text::from("author:"), author])),
        txn,
        expected_data: match error {
            Some(_) => Value::Null,
            None => json!({ "existedAlready": false }),
        },
        expected_error: error.map(Into::into),
        common: as_seed(WRITER),
        ..Default::default()
    }
    .into()
}

fn books(seed: u64, expected: Value) -> Action {
    Request {
        request: r#"query { Book { title } }"#.into(),
        expected_data: json!({ "Book": expected }),
        common: as_seed(seed),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Action>, clients: &'static [ClientType]) {
    TestCase {
        id,
        actions,
        client_types: Some(clients),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.link")]
fn a_link_needs_the_right_to_create_under_the_object_it_names() {
    let mut actions = library(LIBRARY);
    actions.extend([
        refused(
            r#"mutation { add_Book(input: {title: "Emma", author: "{ann}"}) { _docID } }"#,
            &["ann"],
            "not authorized to create document ",
        ),
        add_dune(),
        link(Text::reference("ann"), None, Some(REFUSED)),
        // The same words for an author that does not exist.
        link("absent".into(), None, Some(REFUSED)),
        books(STRANGER, json!([])),
        // Clearing the link is the owner's, and does not open the way.
        DeleteDACActorRelationship {
            collection: "Book".into(),
            doc_id: Text::reference("dune"),
            relation: "author".into(),
            target_actor: Some(Text::concat([
                Text::from("author:"),
                Text::reference("mike"),
            ])),
            expected_data: json!({ "recordFound": true }),
            common: as_seed(WRITER),
            ..Default::default()
        }
        .into(),
        link(Text::reference("ann"), None, Some(REFUSED)),
        link(Text::reference("mike"), None, None),
        // Ann's owner lets the writer publish her: the link is admitted.
        publisher("ann", WRITER),
        link(Text::reference("ann"), None, None),
        books(STRANGER, json!([{ "title": "Dune" }])),
    ]);
    run(integration_test::scenario_id!(), actions, CLIENTS);
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.link")]
fn a_link_in_a_transaction_is_decided_in_it() {
    let mut actions = library(LIBRARY);
    actions.extend([
        add_dune(),
        TxnBegin {
            common: as_seed(WRITER),
            ..Default::default()
        }
        .into(),
        link(Text::reference("ann"), Some(0), Some(REFUSED)),
        TxnBegin {
            common: as_seed(WRITER),
            ..Default::default()
        }
        .into(),
        // An author this transaction creates, for whom the writer publishes.
        mutation(
            r#"mutation { add_Author(input: {name: "Pen"}) { _docID } }"#,
            &[],
            Some(("pen", "/data/add_Author/0/_docID")),
            Some(1),
        ),
        mutation(
            r#"mutation { add_Book(input: {title: "Arrakis", author: "{pen}"}) { _docID } }"#,
            &["pen"],
            None,
            Some(1),
        ),
        link(Text::reference("pen"), Some(1), None),
        TxnCommit {
            txn: 1,
            common: as_seed(WRITER),
            ..Default::default()
        }
        .into(),
        books(STRANGER, json!([])),
    ]);
    // The CLI changes no relationship in a transaction.
    run(
        integration_test::scenario_id!(),
        actions,
        &[ClientType::InProcess, ClientType::RustHttp],
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.create_gate.bound_field")]
fn a_bound_field_cannot_be_set_changed_or_cleared_after_the_create() {
    // Anyone may create here, so a book may have no author.
    let open = LIBRARY.replace("create: author->publish", r#"create: "*""#);
    let mut actions = library(&open);
    actions.extend([
        add_dune(),
        mutation(
            r#"mutation { add_Book(input: {title: "Beowulf"}) { _docID } }"#,
            &[],
            Some(("beowulf", "/data/add_Book/0/_docID")),
            None,
        ),
        refused(
            r#"mutation { update_Book(docID: "{beowulf}", input: {author: "{ann}"}) { _docID } }"#,
            &["beowulf", "ann"],
            UNCHANGED,
        ),
        refused(
            r#"mutation { update_Book(docID: "{dune}", input: {_authorID: "{ann}"}) { _docID } }"#,
            &["dune", "ann"],
            UNCHANGED,
        ),
        refused(
            r#"mutation { update_Book(docID: "{dune}", input: {_authorID: null}) { _docID } }"#,
            &["dune"],
            UNCHANGED,
        ),
        // Every document the filter picks, in one mutation.
        refused(
            r#"mutation { update_Book(filter: {}, input: {title: "Moved", author: "{ann}"}) { _docID } }"#,
            &["ann"],
            UNCHANGED,
        ),
        refused(
            r#"mutation { upsert_Book(filter: {title: {_eq: "Dune"}}, add: {title: "Dune", author: "{mike}"}, update: {author: "{ann}"}) { _docID } }"#,
            &["ann", "mike"],
            UNCHANGED,
        ),
        // The related side holds no such field.
        refused(
            r#"mutation { update_Author(docID: "{mike}", input: {written: ["{beowulf}"]}) { _docID } }"#,
            &["mike", "beowulf"],
            r#"Argument "input" has invalid value"#,
        ),
        Request {
            request: r#"query { Book(order: {title: ASC}) { title _authorID } }"#.into(),
            expected_data: json!({ "Book": [
                { "title": "Beowulf", "_authorID": null },
                { "title": "Dune", "_authorID": m::r("mike") },
            ] }),
            common: as_seed(WRITER),
            ..Default::default()
        }
        .into(),
        books(STRANGER, json!([])),
    ]);
    run(integration_test::scenario_id!(), actions, CLIENTS);
}
