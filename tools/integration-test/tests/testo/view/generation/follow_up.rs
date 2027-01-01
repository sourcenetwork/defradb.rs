//! Refreshes of a view whose build runs queue one follow-up build, and every
//! later one joins it: the action list shows one build at a time.

use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{
    AddCollection, AddDoc, AddView, ListActions, RefreshViews, Request,
};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::json;
use testo::prelude::IntoAsync;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const VIEW: &str = "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q";

/// Go claims the refresh action per collection, so a second refresh of a
/// view whose refresh runs fails with `action already in progress`.
#[test]
#[mantra_macros::req_test("defra.view.refresh.all_scope_follow_up")]
#[mantra_macros::req_test("defra.view.status.build_action")]
fn refreshes_during_a_running_build_wait_on_one_follow_up() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "Ada"})),
                ..Default::default()
            }
            .into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews::default().into_async(),
            RefreshViews::default().into_async(),
            RefreshViews::default().into_async(),
            ListActions {
                expected_data: json!({"actions": [m::object(json!({
                    "CollectionID": VIEW, "Action": 2, "Status": 1, "Subject": m::cid(),
                }))]}),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                expected_data: json!({"actions": []}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name } }".into(),
                expected_data: json!({"UserView": [{"name": "Ada"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
