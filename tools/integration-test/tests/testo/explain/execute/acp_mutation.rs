use integration_test::actions::{AddNACActorRelationship, Close, Request, Start};
use integration_test::scenario::{Common, Text};
use integration_test::test_case::TestCase;
use serde_json::json;

use super::acp_support::{private_collection, private_doc, private_policy, read_name};

fn explained_update() -> Text {
    Text::concat([
        Text::from("mutation @explain(type: execute) { update_Users(docID: \""),
        Text::reference("secret_doc"),
        Text::from("\", input: {name: \"changed\"}) { name } }"),
    ])
}

fn explained_delete() -> Text {
    Text::concat([
        Text::from("mutation @explain(type: execute) { delete_Users(docID: \""),
        Text::reference("secret_doc"),
        Text::from("\") { name } }"),
    ])
}

fn plain_update() -> Text {
    Text::concat([
        Text::from("mutation { update_Users(docID: \""),
        Text::reference("secret_doc"),
        Text::from("\", input: {name: \"changed\"}) { name } }"),
    ])
}

fn plain_delete() -> Text {
    Text::concat([
        Text::from("mutation { delete_Users(docID: \""),
        Text::reference("secret_doc"),
        Text::from("\") { name } }"),
    ])
}

fn read_missing(identity_seed: u64) -> Request {
    Request {
        request: "query { Users { name } }".into(),
        expected_data: json!({ "Users": [] }),
        common: Common {
            identity_seed: Some(identity_seed),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
fn execute_explain_refuses_unpermitted_updates_and_deletes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            Request {
                request: explained_update(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "secret").into(),
            Request {
                request: explained_delete(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "secret").into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
#[ignore = "a DAC bypass gives no standing in the relationship log: a write by an actor who does not write the document is refused when its block is judged (defra.acp.documents.pin)"]
fn execute_explain_bypass_admin_updates_the_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            AddNACActorRelationship {
                relation: "admin".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: explained_update(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "changed").into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.explain.execute.permission")]
#[ignore = "a DAC bypass gives no standing in the relationship log: a write by an actor who does not write the document is refused when its block is judged (defra.acp.documents.pin)"]
fn plain_mutation_bypass_admin_updates_and_deletes_the_document() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            private_policy().into(),
            private_collection().into(),
            private_doc("secret", "secret_doc").into(),
            AddNACActorRelationship {
                relation: "admin".into(),
                target_identity_seed: Some(2),
                expected_data: json!({ "existedAlready": false }),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: plain_update(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_name(1, "changed").into(),
            Request {
                request: plain_delete(),
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            read_missing(1).into(),
        ],
        ..Default::default()
    }
    .execute();
}
