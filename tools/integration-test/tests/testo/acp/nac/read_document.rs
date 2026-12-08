//! Ported from tests/integration/acp/nac/read_document_test.go at defradb 137dc624052b.
//! License: AGPL-3.0-only OR LicenseRef-BSL-tests. Copyright 2026 Democratized Data Foundation.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, Close, Request, Start, SubscriptionRequest,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use serde_json::json;
use testo::action::ActionInstance;

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: get-collection";

fn as_seed(seed: u64) -> Common {
    Common {
        identity_seed: Some(seed),
        ..Default::default()
    }
}

/// NAC started by identity 1, which adds a collection and a document, then
/// `read` runs.
fn read_after_setup(read: Request) -> Vec<ActionInstance<Actions>> {
    vec![
        Close {
            keep_data: true,
            ..Default::default()
        }
        .into(),
        Start {
            enable_nac: true,
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({ "name": "Shahzad" })),
            common: as_seed(1),
            ..Default::default()
        }
        .into(),
        read.into(),
    ]
}

#[test]
#[mantra_macros::req_test("go.acp.nac.gates.documents")]
fn nac_gates_read_document_authorized_identity_allow_access() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: read_after_setup(Request {
            request: "query{ User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Shahzad" }] }),
            common: as_seed(1),
            ..Default::default()
        }),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.acp.nac.gates.documents")]
fn nac_gates_read_document_no_identity_not_authorized_error() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: read_after_setup(Request {
            request: "query{ User { name } }".into(),
            expected_error: Some(NOT_AUTHORIZED.into()),
            ..Default::default()
        }),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.acp.nac.gates.documents")]
fn nac_gates_read_document_wrong_identity_not_authorized_error() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: read_after_setup(Request {
            request: "query{ User { name } }".into(),
            expected_error: Some(NOT_AUTHORIZED.into()),
            common: as_seed(2),
            ..Default::default()
        }),
        ..Default::default()
    }
    .execute();
}

/// A subscription is a read: a caller without `get-collection` gets Go's
/// refusal as the stream's only result, and the stream ends.
#[test]
#[mantra_macros::req_test("defra.acp.nac_core_decision")]
fn a_subscription_by_a_wrong_identity_is_refused_when_it_opens() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: read_after_setup(Request {
            request: "query{ User { name } }".into(),
            expected_data: json!({ "User": [{ "name": "Shahzad" }] }),
            common: as_seed(1),
            ..Default::default()
        })
        .into_iter()
        .chain([SubscriptionRequest {
            subscription: "stream".into(),
            request: Some("subscription { User { name } }".into()),
            expected_error: Some(NOT_AUTHORIZED.into()),
            common: as_seed(2),
            ..Default::default()
        }
        .into()])
        .collect(),
        ..Default::default()
    }
    .execute();
}
