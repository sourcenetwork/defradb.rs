use integration_test::actions::{
    AddCollection, AddNACActorRelationship, Close, NewNode, Request, Start, StorageStats, TxnBegin,
    TxnCommit,
};
use integration_test::m;
use integration_test::scenario::Common;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];
const HTTP_CLIENTS: &[ClientType] = &[ClientType::RustHttp, ClientType::Cli];
const FOO: &str = "bafyreigj37qgcjknekn3jqcmpai5ut6gqsfvjgczmu5iopkeeznjojbqri";

fn byte_counts() -> Value {
    json!({"keys": m::positive(), "key_bytes": m::positive(), "value_bytes": m::positive()})
}

fn report(versions: bool) -> Value {
    let one = versions.then_some(1);
    json!({
        "total": if versions { m::same("total") } else { m::all(json!([byte_counts(), m::same("total")])) },
        "stores": m::object(json!({"datastore": byte_counts(), "blockstore": byte_counts()})),
        "collections": {
            (FOO): m::object(json!({
                "names": ["Foo"],
                "datastore_by_kind": m::object(json!({"indexes": m::object(json!({"keys": 1}))})),
                "fields": {"name": {
                    "blocks": if versions { m::same("field_blocks") } else { m::all(json!([byte_counts(), m::same("field_blocks")])) },
                    "documents": one,
                    "versions": versions.then_some(2),
                    "max_versions_per_document": versions.then_some(2)
                }}
            }))
        },
        "block_kinds": m::object(json!({"lww": byte_counts()})),
        "unattributed_datastore": m::object(json!({"keys": m::at_least(0)})),
        "unattributed_blocks": m::object(json!({"keys": m::at_least(0)}))
    })
}

#[test]
#[mantra_macros::req_test("defra.storage.live_stats")]
fn a_running_node_reports_committed_storage() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            NewNode::default().into(),
            AddCollection {
                sdl: "type Foo { name: String @index }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            Request {
                txn: Some(0),
                request: r#"mutation { add_Foo(input: [{ name: "private value" }]) { _docID } }"#
                    .into(),
                expected_data: json!({"add_Foo": [{"_docID": m::doc_id()}]}),
                ..Default::default()
            }
            .into(),
            StorageStats {
                txn: Some(0),
                expected_data: m::object(json!({
                    "collections": {(FOO): m::object(json!({"fields": {}}))}
                })),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { update_Foo(filter: {name: {_eq: "private value"}}, input: {name: "updated value"}) { name } }"#.into(),
                expected_data: json!({"update_Foo": [{"name": "updated value"}]}),
                ..Default::default()
            }
            .into(),
            StorageStats {
                expected_data: m::all(json!([report(false), m::same("report")])),
                ..Default::default()
            }
            .into(),
            StorageStats {
                versions: Some("false".into()),
                expected_data: m::same("report"),
                ..Default::default()
            }
            .into(),
            StorageStats {
                versions: Some("true".into()),
                expected_data: report(true),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.storage.live_stats")]
fn storage_stats_requires_bypass_dac_under_nac() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(CLIENTS),
        actions: vec![
            NewNode::default().into(),
            Close {
                keep_data: true,
                ..Default::default()
            }
            .into(),
            Start {
                enable_nac: true,
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            StorageStats {
                expected_error: Some(
                    "not authorized to perform operation. Permission: bypass-dac".into(),
                ),
                ..Default::default()
            }
            .into(),
            StorageStats {
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_error: Some(
                    "not authorized to perform operation. Permission: bypass-dac".into(),
                ),
                ..Default::default()
            }
            .into(),
            AddNACActorRelationship {
                relation: "bypass-dac".into(),
                target_identity_seed: Some(2),
                expected_data: json!({"existedAlready": false}),
                common: Common {
                    identity_seed: Some(1),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            StorageStats {
                common: Common {
                    identity_seed: Some(2),
                    ..Default::default()
                },
                expected_data: m::object(json!({"total": byte_counts()})),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.storage.live_stats")]
fn invalid_versions_is_a_bad_request() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::RustHttp]),
        actions: vec![
            NewNode::default().into(),
            StorageStats {
                versions: Some("1".into()),
                expected_error: Some("versions must be true or false".into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.storage.live_stats")]
fn storage_stats_reads_a_running_disk_store() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(HTTP_CLIENTS),
        actions: vec![
            NewNode {
                database_dir: Some("storage-stats".into()),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Foo { name: String @index }".into(),
                ..Default::default()
            }
            .into(),
            Request {
                request: r#"mutation { add_Foo(input: [{ name: "on disk" }]) { _docID } }"#.into(),
                expected_data: json!({"add_Foo": [{"_docID": m::doc_id()}]}),
                ..Default::default()
            }
            .into(),
            StorageStats {
                expected_data: report(false),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
