use integration_test::actions::{
    AddCollection, AddDoc, AddView, DeleteCollection, RefreshViews, Request, Truncate,
};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.view.refresh.atomic_cache")]
fn failed_refresh_preserves_previous_rows() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            AddCollection {
                sdl: "type ReceiptSource { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 7})),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "ReceiptSource { value }".into(),
                sdl: "type ReceiptView @materialized(if: true) { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            DeleteCollection {
                names: vec!["ReceiptSource".into()],
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                expected_error: Some(
                    "failed to execute view query: collection not found: ReceiptSource".into(),
                ),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh.atomic_cache")]
fn refresh_replaces_previous_rows() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        actions: vec![
            AddCollection {
                sdl: "type ReceiptSource { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 7})),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 9})),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "ReceiptSource { value }".into(),
                sdl: "type ReceiptView @materialized(if: true) { value: Int }".into(),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "ReceiptSource".into(),
                doc_map: Some(json!({"value": 11})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView(order: {value: ASC}) { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 7}, {"value": 9}]}),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": [{"value": 11}]}),
                ..Default::default()
            }
            .into(),
            Truncate {
                collection: "ReceiptSource".into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("ReceiptView".into()),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { ReceiptView { value } }".into(),
                expected_data: json!({"ReceiptView": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
