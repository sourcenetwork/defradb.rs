//! The view listing (`defra.view.status.listing`): every view with an
//! active version, in name order, with its build action and its status, or
//! one view by name, through every Rust client. Go has no listing, so these
//! scenarios run on no Go node.

use integration_test::actions::{
    eligible_sync, view_status_field as field, Actions, AddCollection, AddDoc, AddView, Close,
    ConnectPeers, DisconnectPeers, ExpectViewStatus, GetCollections, ListViews, NewNode,
    PatchCollection, ReceiveView, RefreshViews, SetActiveCollectionVersion, Start, Truncate,
    ViewSyncRefusal,
};
use integration_test::scenario::{captures, m, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// How long a view-only peer may take to complete a switch.
const SWITCH_MILLIS: u64 = 30_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn users() -> Actions {
    AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
    .into()
}

fn john() -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": "John"})),
        ..Default::default()
    }
    .into()
}

fn view(name: &str, storage: &str) -> Actions {
    AddView {
        query: "User { name }".into(),
        sdl: format!("type {name} @storage(mode: {storage}) {{ name: String }}").into(),
        ..Default::default()
    }
    .into()
}

/// Captures view `name`'s collection ID as `<name>.id` and its active
/// definition as `<name>.version`.
fn capture(name: &str) -> Actions {
    GetCollections {
        collection_name: Some(name.into()),
        filtered: true,
        common: Common {
            capture: captures([
                (format!("{name}.id").as_str(), "/collections/0/CollectionID"),
                (
                    format!("{name}.version").as_str(),
                    "/collections/0/VersionID",
                ),
            ]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn reference(name: &str) -> Value {
    json!({ "$ref": name })
}

/// The listing entry of view `name`, captured by [`capture`], with no build
/// running or failed and `status` as its `Status`.
fn entry(name: &str, status: Value) -> Value {
    json!({
        "Collection": m::object(json!({"Name": name, "IsActive": true})),
        "Execution": {
            "CollectionID": reference(&format!("{name}.id")),
            "Action": 2,
            "Subject": reference(&format!("{name}.version")),
            "Status": 3,
            "Reason": "",
        },
        "Status": status,
    })
}

/// A built, stored view's `Status` with nothing truncated, split or
/// staged.
fn built(name: &str) -> Value {
    json!({
        "ServingDefinition": reference(&format!("{name}.version")),
        "Truncated": false,
        "Sync": eligible_sync(),
        "SplitGroups": 0,
        "Staged": 0,
    })
}

fn listed(name: Option<&str>, views: Value) -> Actions {
    ListViews {
        name: name.map(str::to_owned),
        expected_data: json!({ "views": views }),
        ..Default::default()
    }
    .into()
}

fn refused(name: &str, error: &str) -> Actions {
    ListViews {
        name: Some(name.into()),
        expected_error: Some(error.into()),
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Actions>) {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn the_listing_shows_every_active_view_in_name_order() {
    run(vec![
        users(),
        john(),
        view("BView", "Materialized"),
        view("AView", "Materialized"),
        capture("AView"),
        capture("BView"),
        listed(
            None,
            json!([
                entry("AView", built("AView")),
                entry("BView", built("BView"))
            ]),
        ),
        listed(Some("BView"), json!([entry("BView", built("BView"))])),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
fn a_name_that_is_no_active_view_does_not_exist() {
    run(vec![
        users(),
        view("UserView", "Materialized"),
        refused("NoSuchView", "view 'NoSuchView' does not exist"),
        refused("User", "view 'User' does not exist"),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
fn a_node_without_views_lists_none() {
    run(vec![users(), listed(None, json!([]))]);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn a_truncated_view_is_truncated_and_does_not_sync_until_a_refresh_completes() {
    let truncated = json!({
        "ServingDefinition": reference("UserView.version"),
        "Truncated": true,
        "Sync": ViewSyncRefusal::Truncated.listing_sync("UserView"),
        "SplitGroups": 0,
        "Staged": 0,
    });
    run(vec![
        users(),
        john(),
        view("UserView", "Materialized"),
        capture("UserView"),
        Truncate {
            collection: "UserView".into(),
            ..Default::default()
        }
        .into(),
        listed(None, json!([entry("UserView", truncated)])),
        RefreshViews::default().into(),
        ExpectViewStatus::serving("UserView", reference("UserView.version"))
            .with_truncated(false)
            .with_staged(0)
            .into(),
        listed(None, json!([entry("UserView", built("UserView"))])),
    ]);
}

/// Deactivating the collection a view's output was built from leaves the view
/// serving that output and not syncing, until the collection is active again.
#[test]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
#[mantra_macros::req_test("defra.view.sync.eligibility.built_sources")]
fn a_view_whose_source_is_deactivated_does_not_sync_until_it_is_active_again() {
    let replaced = json!({
        "ServingDefinition": reference("UserView.version"),
        "Truncated": false,
        "Sync": ViewSyncRefusal::SourcesReplaced.listing_sync("UserView"),
        "SplitGroups": 0,
        "Staged": 0,
    });
    run(vec![
        users(),
        capture("User"),
        view("UserView", "Materialized"),
        capture("UserView"),
        listed(None, json!([entry("UserView", built("UserView"))])),
        PatchCollection {
            patch: r#"[{"op": "replace", "path": "/User/IsActive", "value": false}]"#.into(),
            ..Default::default()
        }
        .into(),
        listed(None, json!([entry("UserView", replaced)])),
        SetActiveCollectionVersion {
            version_id: Text::reference("User.version"),
            ..Default::default()
        }
        .into(),
        listed(None, json!([entry("UserView", built("UserView"))])),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn an_on_demand_view_serves_no_stored_definition_and_does_not_sync() {
    let on_demand = json!({
        "ServingDefinition": null,
        "Truncated": false,
        "Sync": ViewSyncRefusal::NotMaterialized { storage: "OnDemand".into() }.listing_sync("UserView"),
        "SplitGroups": 0,
        "Staged": 0,
    });
    run(vec![
        users(),
        john(),
        view("UserView", "OnDemand"),
        capture("UserView"),
        listed(None, json!([entry("UserView", on_demand)])),
    ]);
}

/// A view-only peer's switch waiting for a peer is the view's `Execution`,
/// with its `Reason` and `Pending`, and the view serves nothing yet; once a
/// peer serves the definition, the switch completes and the view serves it.
#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn a_waiting_switch_is_the_views_execution_until_it_completes() {
    let waiting = Text::concat([
        Text::from("switching to definition "),
        Text::reference("first"),
        Text::from(": waiting for a peer that serves definition "),
        Text::reference("first"),
    ]);
    let actions: Vec<Actions> = vec![
        NewNode {
            network: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        NewNode {
            network: true,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            inactive: true,
            common: Common {
                capture: captures([("first", "/versionID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        refused_on("db1"),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        SetActiveCollectionVersion {
            version_id: Text::reference("first"),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ExpectViewStatus {
            view: "UserView".into(),
            status: [
                (field::SERVING_DEFINITION.to_owned(), Value::Null),
                (field::STAGED.to_owned(), json!(0)),
            ]
            .into(),
            execution: m::object(json!({
                "Action": 2,
                "Subject": reference("first"),
                "Status": 1,
                "Reason": waiting,
                "Pending": 0,
            })),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        RefreshViews {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ExpectViewStatus {
            timeout_millis: Some(SWITCH_MILLIS),
            common: on("db1"),
            ..ExpectViewStatus::serving("UserView", reference("first")).with_staged(0)
        }
        .into(),
    ];
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// A view received and not activated has no active version on `node`.
fn refused_on(node: &str) -> Actions {
    ListViews {
        name: Some("UserView".into()),
        expected_error: Some("view 'UserView' does not exist".into()),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// The node with NAC enabled, owned by identity 1.
fn nac_node() -> Vec<Actions> {
    vec![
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
    ]
}

fn listing_as(identity: Option<u64>, expected_error: Option<&str>) -> Actions {
    ListViews {
        expected_data: match expected_error {
            Some(_) => Value::Null,
            None => json!({"views": []}),
        },
        expected_error: expected_error.map(str::to_owned),
        common: Common {
            identity_seed: identity,
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

const NOT_AUTHORIZED: &str = "not authorized to perform operation. Permission: list-view";

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
#[mantra_macros::req_test("go.acp.nac.gates.views")]
fn nac_gates_the_view_listing_authorized_identity_allow_access() {
    let mut actions = nac_node();
    actions.push(listing_as(Some(1), None));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
#[mantra_macros::req_test("go.acp.nac.gates.views")]
fn nac_gates_the_view_listing_no_identity_not_authorized_error() {
    let mut actions = nac_node();
    actions.push(listing_as(None, Some(NOT_AUTHORIZED)));
    run(actions);
}

#[test]
#[mantra_macros::req_test("defra.view.status.listing")]
#[mantra_macros::req_test("go.acp.nac.gates.views")]
fn nac_gates_the_view_listing_wrong_identity_not_authorized_error() {
    let mut actions = nac_node();
    actions.push(listing_as(Some(2), Some(NOT_AUTHORIZED)));
    run(actions);
}
