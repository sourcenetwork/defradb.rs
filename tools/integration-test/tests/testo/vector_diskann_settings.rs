//! A DiskANN index is refused when it is created if its settings could not
//! let one insert fit a merge, through the SDL and through the index API, under
//! every client, and through a view's SDL; one that fits is created and takes
//! writes.

use integration_test::actions::shared::{IndexField, IndexSpec};
use integration_test::actions::{AddCollection, AddView, NewIndex, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// Go carries HNSW only, so its HTTP client cannot create a DiskANN index.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// R at its 1,024 maximum over 1,536 dimensions with 768-byte codes: one
/// insert could stage about 1.4 GB.
const HEAVY_SDL: &str = r#"type Item {
    embedding: [Float32!] @index(name: "embedding_idx", vector: {dimensions: 1536, diskann: {metric: COSINE, R: 1024, m: 768}})
}"#;

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn an_sdl_whose_diskann_insert_cannot_fit_a_merge_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddCollection {
            sdl: HEAVY_SDL.into(),
            expected_error: Some("lower R or m".into()),
            expected_http_status: Some(400),
            ..Default::default()
        }
        .into()],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn an_index_whose_diskann_insert_cannot_fit_a_merge_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Item { embedding: [Float32!] }".into(),
                ..Default::default()
            }
            .into(),
            NewIndex {
                collection: "Item".into(),
                index: IndexSpec {
                    name: "embedding_idx".into(),
                    fields: vec![IndexField {
                        name: "embedding".into(),
                        descending: false,
                    }],
                    vector: Some(json!({
                        "Algorithm": "DISKANN",
                        "Dimensions": 1536,
                        "Metric": "COSINE",
                        "DISKANN": {"R": 1024, "M": 768},
                    })),
                    ..Default::default()
                },
                expected_error: Some("lower R or m".into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn an_m_that_does_not_divide_the_dimensions_is_refused_when_the_index_is_created() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![AddCollection {
            sdl: r#"type Item {
                embedding: [Float32!] @index(name: "embedding_idx", vector: {dimensions: 16, diskann: {metric: COSINE, m: 7}})
            }"#
            .into(),
            expected_error: Some("must divide the dimensions".into()),
            ..Default::default()
        }
        .into()],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

fn wide_vector() -> String {
    let values: Vec<String> = (0..1_536)
        .map(|i| format!("{:.3}", ((i * 7_919) % 2_001) as f32 / 1_000.0 - 1.0))
        .collect();
    format!("[{}]", values.join(", "))
}

/// R at its maximum over 1,536 dimensions, with codes of 192 bytes, stages
/// about 273 MB for one insert: over a merge's budget, under what creation
/// allows, so it is created and takes writes.
#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_wide_diskann_index_under_the_bound_takes_a_write() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: r#"type Item {
                    embedding: [Float32!] @index(name: "embedding_idx", vector: {dimensions: 1536, diskann: {metric: COSINE, R: 1024}})
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: format!(
                    "mutation {{ add_Item(input: {{embedding: {}}}) {{ _docID }} }}",
                    wide_vector()
                )
                .into(),
                expected_data: json!({"add_Item": m::length(1)}),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// A view's SDL creates its index through a path of its own, which refuses the
/// same settings.
fn view(index: &str, expected_error: Option<&str>) -> TestCase {
    TestCase {
        id: "",
        actions: vec![
            AddCollection {
                sdl: "type User { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name }".into(),
                sdl: format!(
                    r#"type UserView {{
                        name: String
                        embedding: [Float32!] @index(name: "embedding_idx", vector: {{{index}}})
                    }}"#
                )
                .into(),
                expected_error: expected_error.map(Into::into),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(CLIENTS),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_view_whose_diskann_insert_cannot_fit_a_merge_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..view(
            "dimensions: 1536, diskann: {metric: COSINE, R: 1024, m: 768}",
            Some("lower R or m"),
        )
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_view_with_an_m_that_does_not_divide_the_dimensions_is_refused() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..view(
            "dimensions: 16, diskann: {metric: COSINE, m: 7}",
            Some("must divide the dimensions"),
        )
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.index.vector.diskann_merge_bounded")]
fn a_view_with_diskann_settings_that_fit_is_created() {
    TestCase {
        id: integration_test::scenario_id!(),
        ..view("dimensions: 1536, diskann: {metric: COSINE, R: 1024}", None)
    }
    .execute();
}
