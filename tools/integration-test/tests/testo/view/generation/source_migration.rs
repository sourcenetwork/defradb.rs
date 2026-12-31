//! A refresh after the view's source gained a migration. A read
//! in a transaction stores the documents it migrates, which changes what a build reads
//! without changing any document's history, and a view's definition does not
//! cover its sources' migrations yet (#5090).

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConfigureMigration, GetCollections, PatchCollection,
    RefreshViews, Request, Truncate, TxnBegin, TxnCommit,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

fn version(capture: &str) -> Actions {
    GetCollections {
        collection_name: Some("Users".into()),
        filtered: true,
        common: Common {
            capture: captures([(capture, "/collections/0/VersionID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn rows(collection: &str, points: i64) -> Actions {
    Request {
        request: format!("query {{ {collection} {{ points }} }}").into(),
        expected_data: json!({ collection: [{"points": points}] }),
        ..Default::default()
    }
    .into()
}

fn refresh() -> Actions {
    RefreshViews {
        collection_name: Some("UserView".into()),
        ..Default::default()
    }
    .into()
}

/// The refresh keeps the version of a document whose history did not change,
/// with its stored output, so the view goes on answering; a truncate and a
/// refresh give the migrated output.
#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn a_refresh_after_a_source_migration_leaves_the_view_readable() {
    refresh_after_a_migration(integration_test::scenario_id!(), "Materialized", 20);
}

/// A `Dagless` view keeps no versions, so its refresh takes every value anew.
#[test]
#[mantra_macros::req_test("defra.view.refresh.migrated_source")]
fn a_refresh_of_a_dagless_view_shows_a_source_migration() {
    refresh_after_a_migration(integration_test::scenario_id!(), "Dagless", 25);
}

/// The view over a document migrated from 20 to 25 returns `refreshed` after
/// a refresh, and 25 after a truncate and another.
fn refresh_after_a_migration(id: &'static str, storage: &str, refreshed: i64) {
    let actions: Vec<Actions> = vec![
        AddCollection {
            sdl: "type Users { points: Int }".into(),
            ..Default::default()
        }
        .into(),
        version("version1"),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"points": 20})),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "Users { points }".into(),
            sdl: format!("type UserView @storage(mode: {storage}) {{ points: Int }}").into(),
            ..Default::default()
        }
        .into(),
        rows("UserView", 20),
        PatchCollection {
            patch: r#"[{"op": "add", "path": "/Users/Fields/-",
                "value": {"Name": "level", "Kind": "Int"}}]"#
                .into(),
            ..Default::default()
        }
        .into(),
        version("version2"),
        ConfigureMigration {
            source_version_id: Text::reference("version1"),
            destination_version_id: Text::reference("version2"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({"field": "points", "value": 5}),
                    path: "bin/lenses/increment.wasm".into(),
                }]),
            },
            ..Default::default()
        }
        .into(),
        TxnBegin::default().into(),
        Request {
            txn: Some(0),
            request: "query { Users { points } }".into(),
            expected_data: json!({"Users": [{"points": 25}]}),
            ..Default::default()
        }
        .into(),
        TxnCommit::default().into(),
        refresh(),
        rows("UserView", refreshed),
        Truncate {
            collection: "UserView".into(),
            ..Default::default()
        }
        .into(),
        refresh(),
        rows("UserView", 25),
    ];
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
