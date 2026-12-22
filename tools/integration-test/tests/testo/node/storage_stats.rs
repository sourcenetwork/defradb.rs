use integration_test::actions::{
    AddCollection, NewNode, Request, Start, StorageStats, TxnBegin, TxnDiscard,
};
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::{json, Value};

fn report(versions: Value) -> Value {
    m::object(json!({
        "total": m::all(json!([
            m::object(json!({
                "keys": m::positive(),
                "key_bytes": m::positive(),
                "value_bytes": m::positive(),
            })),
            m::same("total"),
        ])),
        "stores": m::object(json!({
            "datastore": m::object(json!({"keys": m::positive()})),
            "blockstore": m::object(json!({"keys": m::positive()})),
        })),
        "collections": [m::object(json!({
            "id": m::cid(),
            "names": ["Article"],
            "datastore_by_kind": m::object(json!({
                "indexes": m::object(json!({"keys": m::positive(), "key_bytes": m::positive()})),
            })),
            "fields": m::object(json!({
                "title": m::object(json!({
                    "blocks": m::object(json!({"keys": 2})),
                    "documents": versions.as_u64().map(|_| 1),
                    "versions": versions,
                    "max_versions_per_document": versions,
                })),
            })),
        }))],
    }))
}

#[test]
#[mantra_macros::req_test("defra.storage_stats.live")]
fn a_running_node_reports_index_bytes_and_optional_versions() {
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        actions: vec![
            NewNode {
                database_dir: Some("storage-stats".into()),
                own_process: true,
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Article { title: String @index }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Article(input: {title: "first"}) { title } }"#.into(),
                expected_data: json!({"add_Article": [{"title": "first"}]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_Article(filter: {title: {_eq: "first"}}, input: {title: "second"}) { title } }"#.into(),
                expected_data: json!({"update_Article": [{"title": "second"}]}),
                ..Default::default()
            }
            .into(),
            StorageStats {
                expected_data: report(Value::Null),
                ..Default::default()
            }
            .into(),
            StorageStats {
                versions: Some("false".into()),
                expected_data: report(Value::Null),
                ..Default::default()
            }
            .into(),
            StorageStats {
                versions: Some("true".into()),
                expected_data: report(json!(2)),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            StorageStats {
                txn: Some(0),
                expected_error: Some("storage statistics do not run in a transaction".into()),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.storage_stats.live")]
fn storage_stats_requires_node_document_read_permission() {
    let owner = Common {
        identity_seed: Some(1),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        actions: vec![
            Start {
                enable_nac: true,
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            StorageStats {
                expected_error: Some(
                    "not authorized to perform operation. Permission: read-document".into(),
                ),
                ..Default::default()
            }
            .into(),
            StorageStats {
                versions: Some("false".into()),
                common: owner,
                expected_data: m::object(json!({"collections": []})),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}

/// The CLI's `--versions` flag cannot send a malformed value.
#[test]
#[mantra_macros::req_test("defra.storage_stats.live")]
fn storage_stats_refuses_a_malformed_versions_value() {
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        actions: vec![
            NewNode::default().into(),
            StorageStats {
                versions: Some("invalid".into()),
                expected_error: Some("400 Bad Request: versions must be true or false".into()),
                ..Default::default()
            }
            .into(),
        ],
        client_types: Some(&[ClientType::RustHttp]),
        ..Default::default()
    }
    .execute();
}

/// A deterministic 16-dimensional vector for `id`, spread over the sphere
/// well enough for a DiskANN graph to be built.
fn vector(id: u64) -> String {
    let mut state = id.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let values: Vec<String> = (0..16)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            format!("{:.3}", (state % 2_001) as f32 / 1_000.0 - 1.0)
        })
        .collect();
    format!("[{}]", values.join(", "))
}

/// The vectors a DiskANN index holds before its quantizer is trained, and the
/// ones past them that wait in its pending log for a merge.
const TRAINED: u64 = 1_024;
const PENDING: u64 = 76;
const BATCH: u64 = 100;

#[test]
#[mantra_macros::req_test("defra.storage_stats.vector_pending")]
fn storage_stats_counts_a_diskann_indexs_pending_vectors() {
    let mut actions = vec![
        NewNode {
            database_dir: Some("storage-stats-vector-pending".into()),
            // The sweep merges pending vectors: left to its schedule, a slow
            // run would drain the log before the stats are read.
            vector_index_sweep_ms: Some(0),
            ..Default::default()
        }
        .into(),
        AddCollection {
            sdl: r#"type Item {
                embedding: [Float32!] @index(name: "embedding_idx", vector: {dimensions: 16, diskann: {metric: COSINE, R: 24, m: 8}})
            }"#
            .into(),
            ..Default::default()
        }
        .into(),
    ];
    // The last batch trains the quantizer at its 1,024th vector, and the
    // vectors after that are pending.
    let total = TRAINED + PENDING;
    assert_eq!(total % BATCH, 0);
    for batch in 0..total / BATCH {
        let inputs: Vec<String> = (batch * BATCH + 1..=(batch + 1) * BATCH)
            .map(|id| format!("{{embedding: {}}}", vector(id)))
            .collect();
        actions.push(
            Request {
                request: format!(
                    "mutation {{ add_Item(input: [{}]) {{ _docID }} }}",
                    inputs.join(", ")
                )
                .into(),
                expected_data: json!({"add_Item": m::length(BATCH)}),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.push(
        StorageStats {
            expected_data: m::object(json!({
                "collections": [m::object(json!({
                    "names": ["Item"],
                    "datastore_by_kind": m::object(json!({
                        "indexes": m::object(json!({"keys": m::positive()})),
                        "vector_pending": m::object(json!({
                            "keys": PENDING,
                            "key_bytes": m::positive(),
                            "value_bytes": m::positive(),
                        })),
                    })),
                }))],
            })),
            ..Default::default()
        }
        .into(),
    );
    TestCase {
        id: integration_test::scenario_id!(),
        without_db: true,
        actions,
        client_types: Some(&[ClientType::RustHttp, ClientType::Cli]),
        ..Default::default()
    }
    .execute();
}
