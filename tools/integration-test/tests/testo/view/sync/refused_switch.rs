//! A view-only peer's switch whose view does not sync by the peer's own
//! definitions pulls nothing and lists why, and follows a definition change
//! that gives another reason.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddView, GetCollections, NewNode, PatchCollection,
    RefreshViews, Request, TxnBegin, TxnCommit, ViewBuildStatus, ViewGrouping, ViewSyncRefusal,
    WaitForViewBuild,
};
use integration_test::scenario::{captures, m, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use integration_test::USER_ACP_POLICY;
use serde_json::json;
use testo::action::ActionInstance;

fn on_db0() -> Common {
    Common {
        node: Some("db0".into()),
        ..Default::default()
    }
}

/// The view's switch is listed with nothing pending and `refusal` as reason.
fn listed(refusal: ViewSyncRefusal) -> ActionInstance<Actions> {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        subject: Some(Text::reference("cid")),
        status: ViewBuildStatus::InProgress,
        reason: Some(format!(": {}", refusal.text("UserView"))),
        pending: Some(0),
        common: on_db0(),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
#[mantra_macros::req_test("defra.view.sync.eligibility.ineligible")]
fn a_refused_switch_lists_why_and_follows_a_policy_change() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        without_db: true,
        actions: vec![
            NewNode {
                network: true,
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            AddDACPolicy {
                policy: USER_ACP_POLICY.into(),
                expected_data: json!({ "policyID": m::nonempty_string() }),
                common: Common {
                    identity_seed: Some(1),
                    capture: captures([("policy", "/policyID")]),
                    ..on_db0()
                },
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Author @governed(root: \"users-root\") { name: String books: [Book] } \
                      type Book { title: String author: Author }"
                    .into(),
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: "type UserView @storage(mode: Materialized) { name: String books: [BookOf] } \
                      interface BookOf { title: String }"
                    .into(),
                query: "Author { name books { title } }".into(),
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                common: Common {
                    capture: captures([
                        ("view", "/collections/0/CollectionID"),
                        ("cid", "/collections/0/VersionID"),
                    ]),
                    ..on_db0()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/Book/IsActive", "value": false}]"#.into(),
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            // An autocommit refresh would wait for the switch; a commit does not.
            TxnBegin {
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                txn: Some(0),
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                common: on_db0(),
                ..Default::default()
            }
            .into(),
            listed(ViewSyncRefusal::Scope {
                grouping: ViewGrouping::RootDocument,
            }),
            PatchCollection {
                patch: Text::concat([
                    Text::from(r#"[{"op":"add","path":"/Author/Policy","value":{"ID":""#),
                    Text::reference("policy"),
                    Text::from(r#"","ResourceName":"users"}}]"#),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    ..on_db0()
                },
                ..Default::default()
            }
            .into(),
            listed(ViewSyncRefusal::Policy {
                collection: "Author".into(),
            }),
            Request {
                request: "query { UserView { name } }".into(),
                expected_data: json!({"UserView": []}),
                common: on_db0(),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
