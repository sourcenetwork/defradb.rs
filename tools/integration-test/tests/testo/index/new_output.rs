//! `client index new` prints the public JSON shape shared with Go's CLI.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, ListIndexes, NewIndex};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_prints_the_public_json_shape() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Book { title: String }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec {
                    fields: vec![IndexField {
                        name: "title".into(),
                        descending: false,
                    }],
                    ..Default::default()
                },
                expected_data: json!({
                    "Name": "Book_title_ASC",
                    "ID": 1,
                    "Fields": [{"Name": "title", "Descending": false}],
                    "Kind": 0,
                    "KindDescription": {"Unique": false, "Fields": [{"Name": "title", "Descending": false}]},
                    "Unique": false,
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_preserves_descending_fields() {
    let fields =
        json!([{"Name": "title", "Descending": false}, {"Name": "year", "Descending": true}]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection { sdl: "type Book { title: String year: Int }".into(), ..Default::default() }.into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec {
                    name: "by_title_year".into(),
                    fields: vec![IndexField { name: "title".into(), descending: false }, IndexField { name: "year".into(), descending: true }],
                    ..Default::default()
                },
                expected_data: json!({"Name": "by_title_year", "ID": 1,
                    "Fields": fields, "Kind": 0, "KindDescription": {"Unique": false, "Fields": fields}, "Unique": false}),
                ..Default::default()
            }.into(),
            ListIndexes {
                collection: "Book".into(),
                expected_data: json!({"indexes": [m::object(json!({
                    "CollectionName": "Book",
                    "Description": m::object(json!({"Name": "by_title_year", "Fields": fields})),
                }))]}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_preserves_vector_configuration() {
    let vector = json!({"Algorithm": "HNSW", "Metric": "COSINE", "Dimensions": 3,
        "HNSW": {"M": 16, "EfConstruction": 128, "EfSearch": 64}});
    let mut description = vector.clone();
    description["Fields"] = json!(["embedding"]);
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Book { embedding: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec {
                    name: "by_embedding".into(),
                    fields: vec![IndexField {
                        name: "embedding".into(),
                        descending: false,
                    }],
                    vector: Some(vector),
                    ..Default::default()
                },
                expected_data: json!({"Name": "by_embedding", "ID": 1,
                    "Fields": [{"Name": "embedding", "Descending": false}], "Kind": 1,
                    "KindDescription": description, "Unique": false}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn client_index_new_accepts_explicit_case_insensitive_directions() {
    let fields = json!([
        {"Name": "title", "Descending": false},
        {"Name": "author", "Descending": false},
        {"Name": "year", "Descending": true},
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Book { title: String author: String year: Int }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec {
                    name: "by_title_author_year".into(),
                    fields: ["title:ASC", "author:asc", "year:desc"]
                        .into_iter()
                        .map(|name| IndexField {
                            name: name.into(),
                            descending: false,
                        })
                        .collect(),
                    ..Default::default()
                },
                expected_data: json!({
                    "Name": "by_title_author_year",
                    "ID": 1,
                    "Fields": fields,
                    "Kind": 0,
                    "KindDescription": {"Unique": false, "Fields": fields},
                    "Unique": false,
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.cli.new-output")]
fn malformed_index_field_directions_are_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::Cli]),
        actions: vec![
            AddCollection { sdl: "type Book { title: String }".into(), ..Default::default() }.into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec { fields: vec![IndexField { name: "title:BAD".into(), descending: false }], ..Default::default() },
                expected_error: Some("invalid order: expected ASC or DESC. Field: title:BAD".into()),
                ..Default::default()
            }.into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec { fields: vec![IndexField { name: "title:DESC:extra".into(), descending: false }], ..Default::default() },
                expected_error: Some("invalid or malformed field description. Field: title:DESC:extra".into()),
                ..Default::default()
            }.into(),
            NewIndex {
                collection: "Book".into(),
                index: IndexSpec { fields: vec![IndexField { name: "title".into(), descending: false }], ..Default::default() },
                expected_data: json!({"Name": "Book_title_ASC", "ID": 1,
                    "Fields": [{"Name": "title", "Descending": false}], "Kind": 0,
                    "KindDescription": {"Unique": false, "Fields": [{"Name": "title", "Descending": false}]}, "Unique": false}),
                ..Default::default()
            }.into(),
        ],
        ..Default::default()
    }.execute();
}
