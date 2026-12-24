//! `client index new` prints the public JSON shape shared with Go's CLI.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{
    AddCollection, AddNACActorRelationship, Close, ListIndexes, NewIndex, Start, TxnBegin,
};
use integration_test::m;
use integration_test::scenario::{Common, DEFAULT_NODE};
use integration_test::test_case::{State, TestCase};
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::prelude::Multiplier;

const LISTING_SCHEMA: &str = r#"
    type Book @index(name: "by_year", includes: [{field: "year", direction: DESC}]) {
        year: Int
    }
"#;

fn listed_fields() -> Value {
    json!([{"Name": "year", "Descending": true}])
}

#[test]
#[mantra_macros::req_test("defra.index.http.listing-fields")]
fn http_index_listings_omit_kind_description_fields() {
    let state = testo::action::execute(
        State::default(),
        &ClientType::RustHttp.apply(&[AddCollection {
            sdl: LISTING_SCHEMA.into(),
            ..Default::default()
        }
        .into()]),
    );
    let url = state.url_on(DEFAULT_NODE).unwrap();
    let edge = edge::on_demand().unwrap().clone();
    state
        .block_on(edge.clone().spawn(async move {
            let client = net::http::Client::new(edge);
            for (path, pointer) in [
                ("collections/Book/indexes", "/0/Description"),
                ("collections/indexes", "/Book/0/Description"),
            ] {
                let response = client
                    .get(format!("{url}/api/v0/{path}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(response.status().as_u16(), 200, "{path}");
                let listing = response.json::<Value>().await.unwrap();
                let description = listing.pointer(pointer).expect("listed index description");
                assert_eq!(description["Name"], "by_year", "{path}");
                assert_eq!(description["Fields"], listed_fields(), "{path}");
                assert_eq!(
                    description["KindDescription"],
                    json!({"Unique": false}),
                    "{path}"
                );
            }
        }))
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.index.http.listing-fields")]
fn http_txn_index_listing_for_permitted_member_omits_kind_description_fields() {
    let as_identity = |seed| Common {
        identity_seed: Some(seed),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp]),
        actions: vec![
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: LISTING_SCHEMA.into(),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            AddNACActorRelationship {
                relation: "get-collection".into(),
                target_identity_seed: Some(2),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            AddNACActorRelationship {
                relation: "list-index".into(),
                target_identity_seed: Some(2),
                common: as_identity(1),
                ..Default::default()
            }
            .into(),
            TxnBegin {
                read_only: true,
                common: as_identity(2),
                ..Default::default()
            }
            .into(),
            ListIndexes {
                collection: "Book".into(),
                txn: Some(0),
                common: as_identity(2),
                expected_data: json!({"indexes": [m::object(json!({
                    "Description": m::object(json!({
                        "Name": "by_year",
                        "Fields": listed_fields(),
                        "KindDescription": {"Unique": false},
                    })),
                }))]}),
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
#[mantra_macros::req_test("defra.index.cli.new-directions")]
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
#[mantra_macros::req_test("defra.index.cli.new-directions")]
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
#[mantra_macros::req_test("defra.index.cli.new-refusals")]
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
