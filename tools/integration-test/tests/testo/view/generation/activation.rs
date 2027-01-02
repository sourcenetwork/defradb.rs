//! Activating another definition of a stored view builds it, and the view
//! serves the new definition's output once that build completes.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, Await, GetCollections, Kill, ListActions, NewNode,
    PatchCollection, Request, Restart, SetActiveCollectionVersion, TxnBegin, TxnCommit,
    ViewBuildStatus, Wait, WaitForViewBuild,
};
use integration_test::failing_view_build;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::slow_view_build;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn collection(name: &str) -> AddCollection {
    AddCollection {
        sdl: format!("type {name} {{ name: String }}").into(),
        ..Default::default()
    }
}

fn doc(collection: &str, name: &str) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({"name": name})),
        ..Default::default()
    }
}

fn served(names: &[&str]) -> Request {
    Request {
        request: "query { View(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "View": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        ..Default::default()
    }
}

/// Go keeps returning the rows of the last refresh after a stored view's
/// query changes, until the next `RefreshViews`.
#[test]
#[mantra_macros::req_test("defra.view.generation.activation")]
fn patching_a_stored_view_query_serves_the_new_definition_once_built() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            collection("Users").into(),
            collection("Books").into(),
            doc("Users", "Ada").into(),
            doc("Books", "Dune").into(),
            AddView {
                query: "Books { name }".into(),
                sdl: "type View @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            served(&["Dune"]).into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/View/Query/Query",
                    "value": {"Name": "Users", "Fields": [{"Name": "name"}]}}]"#
                    .into(),
                ..Default::default()
            }
            .into(),
            served(&["Ada"]).into(),
            ListActions {
                expected_data: json!({"actions": []}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Adds a collection `name` of numbers.
fn numbers(name: &str) -> AddCollection {
    AddCollection {
        sdl: format!("type {name} {{ value: Int }}").into(),
        ..Default::default()
    }
}

fn number(collection: &str, value: i64) -> AddDoc {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(json!({"value": value})),
        ..Default::default()
    }
}

/// Patches the query of `view` to read the field `field` of `source`.
fn reads(view: &str, source: &str, field: &str) -> PatchCollection {
    PatchCollection {
        patch: format!(
            r#"[{{"op": "replace", "path": "/{view}/Query/Query",
                "value": {{"Name": "{source}", "Fields": [{{"Name": "{field}"}}]}}}}]"#
        )
        .into(),
        ..Default::default()
    }
}

/// Runs `during` while the first build of `View`'s definition over `Slow`,
/// through a slow lens, runs. `View` read the empty `Empty` before, and
/// `Latest` holds one number. The view is captured as `view` and its version
/// over `Slow` as `slow`.
fn while_slow_builds(id: &'static str, during: Vec<Actions>) {
    while_slow_builds_on(id, RUST_CLIENTS, Vec::new(), during);
}

/// [`while_slow_builds`] through `clients`, on the node `start` starts, or
/// on the test's own when it starts none.
fn while_slow_builds_on(
    id: &'static str,
    clients: &'static [ClientType],
    start: Vec<Actions>,
    during: Vec<Actions>,
) {
    let without_db = !start.is_empty();
    let directory = tempfile::tempdir().unwrap();
    let captured = |name: &str, pointer: &str| -> Actions {
        GetCollections {
            collection_name: Some("View".into()),
            filtered: true,
            common: Common {
                capture: captures([(name, pointer)]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let building = || -> Actions {
        WaitForViewBuild {
            collection_id: Text::reference("view"),
            status: ViewBuildStatus::InProgress,
            timeout_millis: Some(30_000),
            ..Default::default()
        }
        .into()
    };
    let mut actions = start;
    actions.extend([
        numbers("Empty").into(),
        numbers("Slow").into(),
        numbers("Latest").into(),
        number("Latest", 7).into(),
        slow_view_build::add_documents("Slow", Common::default()),
    ]);
    actions.extend(slow_view_build::add_lens(
        directory.path(),
        Common::default(),
    ));
    actions.extend([
        AddView {
            query: "Empty { value }".into(),
            sdl: "type View { value: Int }".into(),
            transform_cid: slow_view_build::transform(),
            ..Default::default()
        }
        .into(),
        captured("view", "/collections/0/CollectionID"),
        PatchCollection {
            r#async: true,
            ..reads("View", "Slow", "value")
        }
        .into(),
        building(),
        // The build is listed just before it is under way.
        Wait {
            millis: Some(200),
            ..Default::default()
        }
        .into(),
        captured("slow", "/collections/0/VersionID"),
        building(),
    ]);
    actions.extend(during);
    TestCase {
        id,
        client_types: Some(clients),
        without_db,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// `View` comes to return the output of its version over `Slow`.
fn serves_slow() -> Actions {
    Request {
        request: "query { View(filter: {value: {_lt: 2}}, order: {value: ASC}) { value } }".into(),
        expected_data: json!({"View": [{"value": 0}, {"value": 1}]}),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// The second patch lands while the first one's build, through a slow lens,
/// runs: the second definition is built and served, whatever becomes of the
/// first one's build.
#[test]
#[mantra_macros::req_test("defra.view.generation.activation")]
#[mantra_macros::req_test("defra.view.generation.latest_wins")]
fn patching_a_view_while_its_last_patch_builds_serves_the_latest_definition() {
    while_slow_builds(
        integration_test::scenario_id!(),
        vec![
            reads("View", "Latest", "value").into(),
            Await::default().into(),
            WaitForViewBuild {
                collection_id: Text::reference("view"),
                status: ViewBuildStatus::NotListed,
                timeout_millis: Some(30_000),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { View { value } }".into(),
                expected_data: json!({"View": [{"value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
    );
}

/// Deactivating the version ends its build; activating it again starts one.
#[test]
#[mantra_macros::req_test("defra.view.generation.reactivated")]
fn a_view_deactivated_and_reactivated_while_it_builds_is_built() {
    let active = |active: bool| -> Actions {
        PatchCollection {
            patch: format!(r#"[{{"op": "replace", "path": "/View/IsActive", "value": {active}}}]"#)
                .into(),
            ..Default::default()
        }
        .into()
    };
    while_slow_builds(
        integration_test::scenario_id!(),
        vec![
            active(false),
            SetActiveCollectionVersion {
                version_id: Text::reference("slow"),
                ..Default::default()
            }
            .into(),
            Await::default().into(),
            serves_slow(),
        ],
    );
}

/// One transaction activates another definition and then the one being built
/// again: the first ends its build, so the second starts one.
#[test]
#[mantra_macros::req_test("defra.view.generation.reactivated")]
#[mantra_macros::req_test("defra.view.generation.latest_wins")]
fn a_transaction_that_leaves_and_returns_to_the_building_definition_builds_it() {
    while_slow_builds(
        integration_test::scenario_id!(),
        vec![
            TxnBegin::default().into(),
            PatchCollection {
                txn: Some(0),
                ..reads("View", "Latest", "value")
            }
            .into(),
            SetActiveCollectionVersion {
                txn: Some(0),
                version_id: Text::reference("slow"),
                ..Default::default()
            }
            .into(),
            TxnCommit::default().into(),
            Await::default().into(),
            serves_slow(),
        ],
    );
}

/// The node is killed while the build runs, and once it is started again it
/// builds the view, with nothing asking for it.
#[test]
#[mantra_macros::req_test("defra.view.generation.restart")]
fn a_build_the_nodes_death_ends_runs_again_once_it_starts() {
    while_slow_builds_on(
        integration_test::scenario_id!(),
        &[ClientType::RustHttp],
        vec![NewNode {
            own_process: true,
            database_dir: Some("".into()),
            ..Default::default()
        }
        .into()],
        vec![
            Kill::default().into(),
            Restart::default().into(),
            serves_slow(),
        ],
    );
}

/// `Broken` owes a build that always fails; patching `View`, which has
/// nothing to do with it, still builds and serves `View`'s new definition.
#[test]
#[mantra_macros::req_test("defra.view.generation.activation")]
#[mantra_macros::req_test("defra.view.generation.failed_build")]
fn a_view_whose_build_fails_does_not_stop_another_views_activation() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            collection("Users").into(),
            collection("Books").into(),
            doc("Users", "Ada").into(),
            doc("Books", "Dune").into(),
            numbers("Good").into(),
            numbers("Bad").into(),
            number("Good", 7).into(),
            AddDoc {
                collection: "Bad".into(),
                doc_map: Some(json!({})),
                ..Default::default()
            }
            .into(),
            failing_view_build::add_lens("value").into(),
            AddView {
                query: "Good { value }".into(),
                sdl: "type Broken { value: Int }".into(),
                transform_cid: failing_view_build::transform(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Books { name }".into(),
                sdl: "type View { name: String }".into(),
                ..Default::default()
            }
            .into(),
            reads("Broken", "Bad", "value").into(),
            served(&["Dune"]).into(),
            reads("View", "Users", "name").into(),
            served(&["Ada"]).into(),
            Request {
                request: "query { Broken { value } }".into(),
                expected_data: json!({"Broken": [{"value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
