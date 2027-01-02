//! An update or delete that names no document (`defra.acp.untargeted_mutation`)
//! is decided for each document, in autocommit and in a transaction.

use integration_test::actions::{AddDACActorRelationship, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::scenario::{Common, Text};
use serde_json::{json, Value};

use super::guarded::{
    add, ask, ask_in, refused, run, sees, users, Action, CLIENTS, OWNER, STRANGER,
};

/// Reads John and nothing else.
const READER: u64 = 3;
/// Reads, updates and deletes John and nothing else.
const EDITOR: u64 = 4;

const DELETE: &str = "mutation { delete_Users { name } }";
const UPDATE: &str = "mutation { update_Users(input: {age: 99}) { name age } }";
const EXPLAINED: &str = "mutation @explain(type: execute) { delete_Users { name } }";
const REFUSED: &str = "document not found or not authorized to access";

/// The owner's `John` and `Jane`, captured as `john` and `jane`.
fn with_two_users() -> Vec<Action> {
    let mut actions = users();
    actions.extend([
        add("Users", OWNER, "john", json!({ "name": "John", "age": 21 })),
        add("Users", OWNER, "jane", json!({ "name": "Jane", "age": 22 })),
    ]);
    actions
}

fn both() -> Value {
    json!([{ "name": "John", "age": 21 }, { "name": "Jane", "age": 22 }])
}

fn grant(seed: u64, relation: &str) -> Action {
    AddDACActorRelationship {
        collection: "Users".into(),
        doc_id: Text::reference("john"),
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

fn begin(seed: Option<u64>) -> Action {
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
fn commit(txn: usize, seed: Option<u64>) -> Action {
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
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn a_caller_that_reads_nothing_changes_nothing() {
    let mut actions = with_two_users();
    for (txn, caller) in [Some(STRANGER), None].into_iter().enumerate() {
        actions.push(ask(caller, DELETE, json!({ "delete_Users": [] })));
        actions.push(ask(caller, UPDATE, json!({ "update_Users": [] })));
        actions.push(begin(caller));
        actions.push(ask_in(
            Some(txn),
            caller,
            DELETE,
            json!({ "delete_Users": [] }),
        ));
        actions.push(ask_in(
            Some(txn),
            caller,
            UPDATE,
            json!({ "update_Users": [] }),
        ));
        // An executed explain writes what the mutation would.
        actions.push(ask_in(Some(txn), caller, EXPLAINED, Value::Null));
        actions.push(commit(txn, caller));
        actions.push(sees(OWNER, both()));
    }
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn a_reader_that_may_not_write_is_refused() {
    let mut actions = with_two_users();
    actions.push(grant(READER, "reader"));
    actions.push(refused(None, Some(READER), DELETE, REFUSED));
    actions.push(refused(None, Some(READER), UPDATE, REFUSED));
    actions.push(begin(Some(READER)));
    actions.push(refused(Some(0), Some(READER), DELETE, REFUSED));
    actions.push(refused(Some(0), Some(READER), UPDATE, REFUSED));
    // An explain reports the refusal in its own answer.
    actions.push(ask_in(
        Some(0),
        Some(READER),
        EXPLAINED,
        json!({ "explain": {
            "executionSuccess": false,
            "executionErrors": [format!("document not found: {REFUSED}")],
            "operationNode": [],
            "planExecutions": 1,
            "sizeOfResult": 0,
        } }),
    ));
    actions.push(commit(0, Some(READER)));
    actions.push(sees(OWNER, both()));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn only_the_readable_documents_are_reached() {
    let mut actions = with_two_users();
    actions.extend([
        grant(EDITOR, "reader"),
        grant(EDITOR, "updater"),
        grant(EDITOR, "deleter"),
    ]);
    let john_updated = || json!({ "update_Users": [{ "name": "John", "age": 99 }] });
    actions.push(ask(Some(EDITOR), UPDATE, john_updated()));
    actions.push(sees(
        OWNER,
        json!([{ "name": "John", "age": 99 }, { "name": "Jane", "age": 22 }]),
    ));
    actions.push(begin(Some(EDITOR)));
    actions.push(ask_in(Some(0), Some(EDITOR), UPDATE, john_updated()));
    actions.push(ask_in(
        Some(0),
        Some(EDITOR),
        DELETE,
        json!({ "delete_Users": [{ "name": "John" }] }),
    ));
    actions.push(commit(0, Some(EDITOR)));
    actions.push(sees(OWNER, json!([{ "name": "Jane", "age": 22 }])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn an_executed_explain_writes_what_its_caller_may() {
    let mut actions = with_two_users();
    actions.extend([
        grant(EDITOR, "reader"),
        grant(EDITOR, "updater"),
        grant(EDITOR, "deleter"),
    ]);
    actions.push(begin(Some(EDITOR)));
    actions.push(ask_in(Some(0), Some(EDITOR), EXPLAINED, Value::Null));
    actions.push(commit(0, Some(EDITOR)));
    actions.push(sees(OWNER, json!([{ "name": "Jane", "age": 22 }])));
    actions.push(begin(Some(OWNER)));
    actions.push(ask_in(Some(1), Some(OWNER), EXPLAINED, Value::Null));
    actions.push(commit(1, Some(OWNER)));
    actions.push(sees(OWNER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn the_owner_reaches_every_document() {
    let mary = || json!([{ "name": "Mary", "age": 23 }]);
    let updated = || {
        json!({ "update_Users": m::unordered(json!([
            { "name": "John", "age": 99 },
            { "name": "Jane", "age": 99 },
        ])) })
    };
    let mut actions = with_two_users();
    // A document of another owner, which this one cannot read.
    actions.push(add(
        "Users",
        STRANGER,
        "mary",
        json!({ "name": "Mary", "age": 23 }),
    ));
    actions.push(ask(Some(OWNER), UPDATE, updated()));
    actions.push(begin(Some(OWNER)));
    actions.push(ask_in(Some(0), Some(OWNER), UPDATE, updated()));
    actions.push(ask_in(
        Some(0),
        Some(OWNER),
        DELETE,
        json!({ "delete_Users": m::unordered(json!([{ "name": "John" }, { "name": "Jane" }])) }),
    ));
    actions.push(commit(0, Some(OWNER)));
    actions.push(sees(OWNER, json!([])));
    actions.push(sees(STRANGER, mary()));
    actions.push(add(
        "Users",
        OWNER,
        "jack",
        json!({ "name": "Jack", "age": 24 }),
    ));
    actions.push(ask(
        Some(OWNER),
        DELETE,
        json!({ "delete_Users": [{ "name": "Jack" }] }),
    ));
    actions.push(sees(OWNER, json!([])));
    actions.push(sees(STRANGER, mary()));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}

/// A statement that names no document writes only what its caller reads, so
/// another writer's edit to a hidden document does not abort it.
#[test]
#[mantra_macros::req_test("defra.acp.untargeted_mutation")]
fn an_edit_to_a_hidden_document_does_not_abort_the_statement() {
    let mut actions = with_two_users();
    let owner_sets_johns_age = |age: usize| {
        ask(
            Some(OWNER),
            Text::concat([
                r#"mutation { update_Users(docID: ""#.into(),
                Text::reference("john"),
                format!(r#"", input: {{age: {age}}}) {{ age }} }}"#).into(),
            ]),
            json!({ "update_Users": [{ "age": age }] }),
        )
    };
    let writes = [
        (
            UPDATE,
            json!({ "update_Users": [{ "name": "Own", "age": 99 }] }),
        ),
        (DELETE, json!({ "delete_Users": [{ "name": "Own" }] })),
    ];
    actions.push(add(
        "Users",
        STRANGER,
        "own",
        json!({ "name": "Own", "age": 1 }),
    ));
    for (txn, (statement, answer)) in writes.into_iter().enumerate() {
        actions.push(begin(Some(STRANGER)));
        actions.push(ask_in(Some(txn), Some(STRANGER), statement, answer));
        // The update writes `age`, and so does the owner.
        actions.push(owner_sets_johns_age(50 + txn));
        actions.push(commit(txn, Some(STRANGER)));
    }
    actions.push(sees(
        OWNER,
        json!([{ "name": "John", "age": 51 }, { "name": "Jane", "age": 22 }]),
    ));
    actions.push(sees(STRANGER, json!([])));
    run(integration_test::scenario_id!(), CLIENTS, actions);
}
