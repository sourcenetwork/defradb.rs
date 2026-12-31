//! `Dagless`, a new view's storage: plain rows that no peer gets, chosen by
//! nothing, by `@dagless` or by `@storage(mode: Dagless)`.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, GetCollections, NewNode,
    PatchCollection, ReceiveView, RefreshViews, Request, UpdateDoc,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const VIEW: &str = "type UserView { name: String }";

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

fn user(name: &str) -> AddDoc {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({ "name": name })),
        ..Default::default()
    }
}

fn user_view(sdl: &str) -> AddView {
    AddView {
        query: "User { name }".into(),
        sdl: sdl.to_string().into(),
        ..Default::default()
    }
}

fn refresh() -> Actions {
    RefreshViews::default().into()
}

fn read(names: &[&str]) -> Request {
    let rows: Vec<_> = names.iter().map(|name| json!({ "name": name })).collect();
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({ "UserView": rows }),
        ..Default::default()
    }
}

/// The view comes to return `names`, once the build a patch started completes.
fn comes_to_read(names: &[&str]) -> Actions {
    let mut request = read(names);
    request.common.eventually = Some(Eventually {
        timeout_millis: Some(30_000),
        ..Default::default()
    });
    request.into()
}

fn listed(storage: &str) -> Actions {
    GetCollections {
        collection_name: Some("UserView".into()),
        expected_data: json!({"collections": [m::object(json!({
            "Name": "UserView",
            "ViewStorage": storage,
        }))]}),
        ..Default::default()
    }
    .into()
}

fn patch_storage(storage: &str) -> Actions {
    PatchCollection {
        patch: json!([{"op": "replace", "path": "/UserView/ViewStorage", "value": storage}])
            .to_string()
            .into(),
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless")]
fn an_added_view_is_dagless_and_a_refresh_follows_its_sources() {
    let mut john = user("John");
    john.common.capture = captures([("john", "/docID")]);
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            john.into(),
            user_view(VIEW).into(),
            listed("Dagless"),
            read(&["John"]).into(),
            UpdateDoc {
                collection: "User".into(),
                doc_id: Text::reference("john"),
                doc_map: json!({ "name": "Johnny" }),
                ..Default::default()
            }
            .into(),
            read(&["John"]).into(),
            refresh(),
            read(&["Johnny"]).into(),
        ],
    );
}

/// A patch between the two stored forms builds the view again, so it shows
/// what was written since its last build; one to the same value does not.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless")]
#[mantra_macros::req_test("defra.view.settings.storage.change")]
fn changing_the_storage_rebuilds_the_view() {
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user("Ada").into(),
            user_view(VIEW).into(),
            user("Bea").into(),
            patch_storage("Dagless"),
            read(&["Ada"]).into(),
            patch_storage("Materialized"),
            comes_to_read(&["Ada", "Bea"]),
            user("Cid").into(),
            patch_storage("Dagless"),
            comes_to_read(&["Ada", "Bea", "Cid"]),
            listed("Dagless"),
        ],
    );
}

/// A `Dagless` view reads what an ordinary query reads on the node, which holds
/// the keys of what it encrypted; only a view that can sync leaves it out.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless")]
#[mantra_macros::req_test("defra.view.encrypted_skip")]
fn it_reads_encrypted_documents_until_it_is_materialized() {
    let mut secret = user("Bea");
    secret.is_doc_encrypted = Some(true);
    let mut secret_field = user("Cid");
    secret_field.encrypted_fields = Some(vec!["name".into()]);
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            user("Ada").into(),
            secret.into(),
            user_view(VIEW).into(),
            read(&["Ada", "Bea"]).into(),
            secret_field.into(),
            user("Dee").into(),
            refresh(),
            read(&["Ada", "Bea", "Cid", "Dee"]).into(),
            patch_storage("Materialized"),
            comes_to_read(&["Ada", "Dee"]),
            patch_storage("OnDemand"),
            read(&["Ada", "Bea", "Cid", "Dee"]).into(),
            patch_storage("Dagless"),
            comes_to_read(&["Ada", "Bea", "Cid", "Dee"]),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless")]
fn a_node_without_its_sources_cannot_build_it() {
    let node = |name: &str| -> Actions {
        NewNode {
            network: true,
            common: on(name),
            ..Default::default()
        }
        .into()
    };
    let refusal = "view UserView cannot be built: this node does not hold every collection it \
                   reads, and its ViewStorage is Dagless; add the collections, or set ViewStorage \
                   to Materialized to pull the view from peers";
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            node("db0").into(),
            node("db1").into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                common: on("db0"),
                ..user_view(VIEW)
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
                storage: Some("Dagless".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("UserView".into()),
                expected_error: Some(refusal.into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                common: on("db1"),
                ..read(&[])
            }
            .into(),
        ],
        without_db: true,
        ..Default::default()
    }
    .execute();
}

/// The version ID holds nothing of how the view is stored, so a node that
/// adds the view with `@dagless` and one that adds it without have one view.
#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless_directive")]
fn the_directive_is_shorthand_for_the_storage_mode() {
    let mut actions: Vec<Actions> = Vec::new();
    for (node, directive, storage) in [
        ("db0", "", "Dagless"),
        ("db1", " @dagless", "Dagless"),
        ("db2", " @storage(mode: Dagless) @dagless", "Dagless"),
        ("db3", " @storage(mode: Materialized)", "Materialized"),
    ] {
        actions.extend([
            NewNode {
                common: on(node),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type User { name: String }".into(),
                common: on(node),
                ..Default::default()
            }
            .into(),
            AddView {
                common: on(node),
                ..user_view(&format!("type UserView{directive} {{ name: String }}"))
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": [m::object(json!({
                    "VersionID": m::same("version"),
                    "CollectionID": m::same("collection"),
                    "ViewStorage": storage,
                }))]}),
                common: on(node),
                ..Default::default()
            }
            .into(),
        ]);
    }
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        without_db: true,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.settings.storage.dagless_directive")]
fn the_directive_beside_another_mode_is_refused() {
    let refused = |directives: &str, mode: &str| -> Actions {
        AddView {
            expected_error: Some(format!(
                "view SDL parse error: @dagless is @storage(mode: Dagless) on a view, so it \
                 cannot be combined with @storage(mode: {mode}). Collection: UserView"
            )),
            ..user_view(&format!("type UserView {directives} {{ name: String }}"))
        }
        .into()
    };
    run(
        integration_test::scenario_id!(),
        vec![
            users(),
            refused("@dagless @storage(mode: Materialized)", "Materialized"),
            refused("@storage(mode: OnDemand) @dagless", "OnDemand"),
            GetCollections {
                collection_name: Some("UserView".into()),
                expected_data: json!({"collections": []}),
                ..Default::default()
            }
            .into(),
        ],
    );
}
