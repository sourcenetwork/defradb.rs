//! New versions of a dagless collection, over documents stored at an old one.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{Actions, ConfigureMigration, GetCollections, PatchCollection};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use serde_json::json;

use super::{add, collection, request, run, update, USER};

fn version_as(name: &str) -> Actions {
    GetCollections {
        collection_name: Some("User".into()),
        expected_data: json!({ "collections": [m::object(json!({ "IsDagless": true }))] }),
        common: Common {
            capture: captures([(name, "/collections/0/VersionID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.dagless.patch")]
#[mantra_macros::req_test("defra.dagless.refused")]
fn stored_documents_read_and_migrate_at_a_new_version() {
    run(vec![
        collection(USER),
        version_as("old"),
        add("User", "john", json!({ "name": "John", "age": 21 })),
        add("User", "ada", json!({ "name": "Ada", "age": 36 })),
        PatchCollection {
            patch: r#"[{ "op": "add", "path": "/User/Fields/-",
                "value": { "Name": "log", "Kind": "String", "Typ": "text" } }]"#
                .into(),
            expected_error: Some(
                "invalid @dagless collection: a CRDT other than lww, pncounter and pcounter needs the commit history. Collection: User"
                    .into(),
            ),
            ..Default::default()
        }
        .into(),
        PatchCollection {
            patch: r#"[{ "op": "add", "path": "/User/Fields/-",
                "value": { "Name": "verified", "Kind": "Boolean" } }]"#
                .into(),
            ..Default::default()
        }
        .into(),
        version_as("new"),
        request(
            "query { User(order: {age: ASC}) { name verified } }",
            json!({ "User": [
                { "name": "John", "verified": null },
                { "name": "Ada", "verified": null },
            ] }),
        ),
        update("User", "john", json!({ "verified": false })),
        ConfigureMigration {
            source_version_id: Text::reference("old"),
            destination_version_id: Text::reference("new"),
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "dst": "verified", "value": true }),
                    path: "bin/lenses/set-default.wasm".into(),
                }]),
            },
            ..Default::default()
        }
        .into(),
        request(
            "query { User(order: {age: ASC}) { name age verified } }",
            json!({ "User": [
                { "name": "John", "age": 21, "verified": false },
                { "name": "Ada", "age": 36, "verified": true },
            ] }),
        ),
        update("User", "ada", json!({ "age": 37 })),
        request(
            "query { User(filter: {verified: {_eq: true}}) { name age } }",
            json!({ "User": [{ "name": "Ada", "age": 37 }] }),
        ),
    ]);
}
