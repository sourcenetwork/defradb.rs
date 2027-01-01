//! A document policy governs a dagless collection as any other.

use integration_test::actions::{
    Actions, AddCollection, AddDACActorRelationship, AddDACPolicy, AddDoc, DeleteDoc, Request,
    SubscriptionRequest, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::{json, Value};

use super::{run, run_on, SUBSCRIBERS};

const OWNER: u64 = 1;
const OTHER: u64 = 2;
const DENIED: &str = "document not found or not authorized to access";

const POLICY: &str = "
name: test
description: a policy
resources:
- name: users
  permissions:
  - name: read
    expr: reader
  - name: update
  - name: delete
  relations:
  - name: reader
    types:
    - actor
";

fn by(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// Creates the document, its ID captured as `capture`.
fn create(capture: &str) -> Actions {
    create_as(OWNER, capture)
}

fn create_as(seed: u64, capture: &str) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": "John" })),
        common: Common {
            retry: true,
            capture: captures([(capture, "/docID")]),
            ..by(seed)
        },
        ..Default::default()
    }
    .into()
}

/// The owner lets `OTHER` read the document.
fn grant() -> Actions {
    AddDACActorRelationship {
        collection: "User".into(),
        doc_id: Text::reference("john"),
        relation: "reader".into(),
        target_identity_seed: Some(OTHER),
        expected_data: json!({ "existedAlready": false }),
        common: by(OWNER),
        ..Default::default()
    }
    .into()
}

fn seen_by(seed: u64, users: Value) -> Actions {
    Request {
        request: "query { User { name } }".into(),
        expected_data: json!({ "User": users }),
        common: by(seed),
        ..Default::default()
    }
    .into()
}

fn delete(seed: u64, expected_error: Option<&str>) -> Actions {
    DeleteDoc {
        collection: "User".into(),
        doc_id: Text::reference("john"),
        expected_error: expected_error.map(Into::into),
        common: by(seed),
        ..Default::default()
    }
    .into()
}

/// The policy, and a dagless collection under it.
fn governed_collection() -> Vec<Actions> {
    vec![
        AddDACPolicy {
            policy: POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                capture: captures([("policy", "/policyID")]),
                ..by(OWNER)
            },
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: Text::concat([
                Text::from(r#"type User @dagless @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
            ..Default::default()
        }
        .into(),
    ]
}

/// Only the owner sees, changes and deletes the document, and a document it
/// creates again after deleting it is its own again.
#[test]
#[mantra_macros::req_test("defra.dagless.access")]
fn a_document_is_its_creators_also_when_created_again() {
    let refused_update: Actions = UpdateDoc {
        collection: "User".into(),
        doc_id: Text::reference("john"),
        doc_map: json!({ "name": "Mine" }),
        expected_error: Some(DENIED.into()),
        common: by(OTHER),
        ..Default::default()
    }
    .into();
    let john = || json!([{ "name": "John" }]);
    let mut actions = governed_collection();
    actions.push(create("john"));
    for again in ["second", "third"] {
        actions.extend([
            seen_by(OWNER, john()),
            seen_by(OTHER, json!([])),
            refused_update.clone(),
            delete(OTHER, Some(DENIED)),
            seen_by(OWNER, john()),
            delete(OWNER, None),
            seen_by(OWNER, json!([])),
            create(again),
        ]);
    }
    run(actions);
}

/// A delete ends the document's owner and grants: a reader of the deleted
/// document isn't one of the next, which belongs to whoever creates it.
#[test]
#[mantra_macros::req_test("defra.dagless.access")]
fn a_delete_ends_its_owner_and_grants() {
    let john = || json!([{ "name": "John" }]);
    let mut actions = governed_collection();
    actions.extend([
        create("john"),
        grant(),
        seen_by(OTHER, john()),
        delete(OWNER, None),
        create("second"),
        seen_by(OWNER, john()),
        seen_by(OTHER, json!([])),
        delete(OWNER, None),
        create_as(OTHER, "third"),
        seen_by(OTHER, john()),
        seen_by(OWNER, json!([])),
    ]);
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.dagless.access")]
fn a_subscription_delivers_only_what_its_subscriber_may_read() {
    let subscribe = |seed: u64, name: &str, count: i64| -> Actions {
        SubscriptionRequest {
            subscription: name.into(),
            request: Some("subscription { User { name } }".into()),
            expected_count: Some(count),
            common: by(seed),
            ..Default::default()
        }
        .into()
    };
    let delivered = |name: &str, events: Value| -> Actions {
        SubscriptionRequest {
            subscription: name.into(),
            expected_data: json!({ "events": events }),
            ..Default::default()
        }
        .into()
    };
    let mut actions = governed_collection();
    actions.extend([
        subscribe(OWNER, "owner", 1),
        subscribe(OTHER, "other", 0),
        create("john"),
        delivered(
            "owner",
            json!([{ "data": { "User": [{ "name": "John" }] } }]),
        ),
        delivered("other", json!([])),
        // A grant announces the document to whom it lets in.
        subscribe(OTHER, "granted", 1),
        grant(),
        delivered(
            "granted",
            json!([{ "data": { "User": [{ "name": "John" }] } }]),
        ),
    ]);
    run_on(SUBSCRIBERS, actions);
}
