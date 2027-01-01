//! A DiskANN index's candidate-list size while inserting (`lBuild`) is 64
//! unless the schema sets it.
//!
//! The setting is read back through the index listing, which is where a user
//! sees the parameters an index was built with.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, ListIndexes, NewIndex};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

/// Go carries HNSW only, so its HTTP client cannot build a DiskANN index.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The collection's indexes are exactly `indexes`, each a name and its
/// `lBuild`.
fn stored_indexes(collection: &str, indexes: &[(&str, u32)]) -> ListIndexes {
    let indexes: Vec<Value> = indexes
        .iter()
        .map(|(name, l_build)| {
            m::object(json!({
                "CollectionName": collection,
                "Description": m::object(json!({
                    "Name": name,
                    "KindDescription": m::object(json!({
                        "DISKANN": m::object(json!({ "LBuild": l_build })),
                    })),
                })),
            }))
        })
        .collect();
    ListIndexes {
        collection: collection.into(),
        expected_data: json!({ "indexes": m::unordered(json!(indexes)) }),
        ..Default::default()
    }
}

fn l_build_of(collection: &str, l_build: u32) -> ListIndexes {
    ListIndexes {
        collection: collection.into(),
        expected_data: json!({
            "indexes": m::unordered(json!([
                m::object(json!({
                    "CollectionName": collection,
                    "Description": m::object(json!({
                        "KindDescription": m::object(json!({
                            "DISKANN": m::object(json!({ "LBuild": l_build })),
                        })),
                    })),
                })),
            ])),
        }),
        ..Default::default()
    }
}

fn collection(name: &str, diskann: &str) -> String {
    format!(
        "type {name} {{ embedding: [Float32!] @index(vector: {{dimensions: 4, diskann: {{{diskann}}}}}) }}"
    )
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_index_without_l_build_is_built_with_64() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: collection("Item", "metric: COSINE").into(),
                ..Default::default()
            }
            .into(),
            l_build_of("Item", 64).into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_index_with_l_build_keeps_it() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: collection("Item", "metric: COSINE, lBuild: 128").into(),
                ..Default::default()
            }
            .into(),
            l_build_of("Item", 128).into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A collection with a bare vector field, to which the index API adds the index.
const BARE: &str = "type Item { embedding: [Float32!] }";

fn new_index(name: &str, config: Value, error: Option<&str>) -> NewIndex {
    NewIndex {
        collection: "Item".into(),
        index: IndexSpec {
            name: name.into(),
            fields: vec![IndexField {
                name: "embedding".into(),
                descending: false,
            }],
            vector: Some(config),
            ..Default::default()
        },
        expected_error: error.map(Into::into),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_index_created_without_a_block_is_stored_with_64() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BARE.into(),
                ..Default::default()
            }
            .into(),
            new_index(
                "by_embedding",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4 }),
                None,
            )
            .into(),
            l_build_of("Item", 64).into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_index_created_with_an_empty_block_is_stored_with_64() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BARE.into(),
                ..Default::default()
            }
            .into(),
            new_index(
                "by_embedding",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4, "DISKANN": {} }),
                None,
            )
            .into(),
            l_build_of("Item", 64).into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// Whether the DiskANN block is left out or spelled as defaults, the second
/// request is the index the first one made; a different `lBuild` makes another.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_diskann_index_repeated_with_its_defaults_spelled_out_is_refused() {
    let refused = "index with the same definition already exists. Name: by_embedding";
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: BARE.into(),
                ..Default::default()
            }
            .into(),
            new_index(
                "by_embedding",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4 }),
                None,
            )
            .into(),
            new_index(
                "again_bare",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4 }),
                Some(refused),
            )
            .into(),
            new_index(
                "again_empty_block",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4, "DISKANN": {} }),
                Some(refused),
            )
            .into(),
            new_index(
                "again_with_l_build_100",
                json!({ "Algorithm": "DISKANN", "Metric": "COSINE", "Dimensions": 4, "DISKANN": { "LBuild": 100 } }),
                None,
            )
            .into(),
            // The refused requests stored nothing and the last one did.
            stored_indexes(
                "Item",
                &[("by_embedding", 64), ("again_with_l_build_100", 100)],
            )
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A collection stored while `lBuild` defaulted to 100 held 100 in both its
/// DiskANN indexes, even the one its SDL omitted `lBuild` for. Applying an SDL
/// that spells 100 for the first and omits it for the second keeps it: the
/// legacy allowance is per index, not applied to the whole collection.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann.default-l-build")]
fn a_collection_with_two_diskann_indexes_is_kept_by_a_partly_legacy_sdl() {
    let both_spelled = "type Item { a: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) b: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) }";
    let partly_omitted = "type Item { a: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE, lBuild: 100}}) b: [Float32!] @index(vector: {dimensions: 4, diskann: {metric: COSINE}}) }";
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: both_spelled.into(),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: partly_omitted.into(),
                if_missing: true,
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}
