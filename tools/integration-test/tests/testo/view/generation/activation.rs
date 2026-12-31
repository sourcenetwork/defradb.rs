//! Activating another definition of a stored view builds it, and the view
//! serves the new definition's output once that build completes.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    AddCollection, AddDoc, AddLens, AddView, Await, GetCollections, LensFile, ListActions,
    PatchCollection, Request, ViewBuildStatus, Wait, WaitForViewBuild,
};
use integration_test::failing_view_build;
use integration_test::scenario::{captures, Common, Text};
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

/// A lens that hands each document on after `spins` turns of an empty loop,
/// so a build through it takes a while.
fn slow_module(spins: u64) -> Vec<u8> {
    wat::parse_str(format!(
        r#"
        (module
          (import "lens" "next" (func $next (result i32)))
          (memory (export "memory") 1)
          (func (export "alloc") (param i32) (result i32) i32.const 1024)
          (func (export "set_param") (param i32) (result i32) i32.const 0)
          (func (export "transform") (result i32)
            (local $left i64)
            i64.const {spins}
            local.set $left
            loop $spin
              local.get $left
              i64.const 1
              i64.sub
              local.tee $left
              i64.eqz
              i32.eqz
              br_if $spin
            end
            call $next))
        "#
    ))
    .unwrap()
}

/// The second patch lands while the first one's build, through a slow lens,
/// runs: the second definition is built and served, whatever becomes of the
/// first one's build.
#[test]
#[mantra_macros::req_test("defra.view.generation.activation")]
#[mantra_macros::req_test("defra.view.generation.latest_wins")]
fn patching_a_view_while_its_last_patch_builds_serves_the_latest_definition() {
    const DOCS: usize = 1500;
    const MODULES: usize = 20;
    // Under the fuel a lens gets for one document.
    const SPINS: u64 = 120_000;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("slow.wasm");
    let docs: Vec<String> = (0..DOCS).map(|n| format!("{{value: {n}}}")).collect();
    let docs = docs.join(", ");
    let build = |status| WaitForViewBuild {
        collection_id: Text::reference("view"),
        status,
        timeout_millis: Some(30_000),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        actions: vec![
            numbers("Empty").into(),
            numbers("Slow").into(),
            numbers("Latest").into(),
            Request {
                request: format!("mutation {{ add_Slow(input: [{docs}]) {{ value }} }}").into(),
                ..Default::default()
            }
            .into(),
            number("Latest", 7).into(),
            LensFile {
                path: path.to_string_lossy().into(),
                contents: Some(slow_module(SPINS)),
                ..Default::default()
            }
            .into(),
            AddLens {
                lens: Lens {
                    lenses: Some(vec![
                        LensModule {
                            arguments: json!(null),
                            path: format!("file://{}", path.display()),
                        };
                        MODULES
                    ]),
                },
                common: Common {
                    capture: captures([("lens", "/lensID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Empty { value }".into(),
                sdl: "type View { value: Int }".into(),
                transform_cid: Some(Text::reference("lens")),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("View".into()),
                filtered: true,
                common: Common {
                    capture: captures([("view", "/collections/0/CollectionID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                r#async: true,
                ..reads("View", "Slow", "value")
            }
            .into(),
            build(ViewBuildStatus::InProgress).into(),
            // The build is listed just before it is under way.
            Wait {
                millis: Some(200),
                ..Default::default()
            }
            .into(),
            build(ViewBuildStatus::InProgress).into(),
            reads("View", "Latest", "value").into(),
            Await::default().into(),
            build(ViewBuildStatus::NotListed).into(),
            Request {
                request: "query { View { value } }".into(),
                expected_data: json!({"View": [{"value": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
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
