use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{
    AddCollection, AddDoc, AddView, ListActions, PatchCollection, RefreshViews, Request, Truncate,
    TxnBegin, TxnCommit, TxnDiscard, UpdateDoc, Wait,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

fn source() -> AddCollection {
    AddCollection {
        sdl: "type User { name: String }".into(),
        ..Default::default()
    }
}

fn view(txn: Option<usize>) -> AddView {
    AddView {
        txn,
        query: "User { name }".into(),
        sdl: "type UserView @materialized(if: true) { name: String }".into(),
        ..Default::default()
    }
}

fn add(txn: Option<usize>, name: &str) -> AddDoc {
    AddDoc {
        txn,
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        ..Default::default()
    }
}

fn read(txn: Option<usize>, names: &[&str]) -> Request {
    read_at(txn, "UserView", names)
}

fn read_at(txn: Option<usize>, alias: &str, names: &[&str]) -> Request {
    let rows: Vec<_> = names.iter().map(|name| json!({"name": name})).collect();
    Request {
        txn,
        request: format!("{{ {alias}: UserView {{ name }} }}").into(),
        expected_data: json!({(alias): rows}),
        common: Common {
            unordered_documents: vec![format!("/data/{alias}")],
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn add_view_builds_from_the_callers_pending_writes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            TxnBegin::default().into(),
            add(Some(0), "before").into(),
            view(Some(0)).into(),
            read(Some(0), &["before"]).into(),
            Request {
                request: "{ UserView { name } }".into(),
                expected_error: Some(r#"Cannot query field "UserView" on type "Query"."#.into()),
                ..Default::default()
            }
            .into(),
            add(Some(0), "later").into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            read(None, &["before"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn refresh_replaces_the_cache_at_the_statement_and_can_be_discarded() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            view(None).into(),
            TxnBegin::default().into(),
            add(Some(0), "discarded").into(),
            RefreshViews {
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            read(Some(0), &["discarded"]).into(),
            ListActions {
                expected_data: json!({"actions": []}),
                ..Default::default()
            }
            .into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
            read_at(None, "AfterDiscard", &[]).into(),
            TxnBegin::default().into(),
            add(Some(1), "before").into(),
            RefreshViews {
                txn: Some(1),
                ..Default::default()
            }
            .into(),
            add(Some(1), "later").into(),
            read(Some(1), &["before"]).into(),
            TxnCommit {
                txn: 1,
                ..Default::default()
            }
            .into(),
            read(None, &["before"]).into(),
            RefreshViews::default().into(),
            read(None, &["before", "later"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn explicit_refresh_conflict_preserves_the_newer_cache() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            add(None, "original").into(),
            view(None).into(),
            add(None, "stale").into(),
            TxnBegin::default().into(),
            RefreshViews {
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            read(Some(0), &["original", "stale"]).into(),
            add(None, "newer").into(),
            RefreshViews::default().into(),
            TxnCommit {
                txn: 0,
                expected_error: Some("transaction conflict".into()),
                ..Default::default()
            }
            .into(),
            read(None, &["original", "stale", "newer"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.failure")]
fn failed_autocommit_refresh_keeps_the_previous_cache() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            TxnBegin::default().into(),
            add(Some(0), "original").into(),
            view(Some(0)).into(),
            read(Some(0), &["original"]).into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            read_at(None, "BeforeFailure", &["original"]).into(),
            Truncate {
                collection: "User".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"remove","path":"/User"}]"#.into(),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some("collection not found".into()),
                ..Default::default()
            }
            .into(),
            read_at(None, "AfterFailure", &["original"]).into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.failure")]
fn failed_refresh_in_txn_keeps_the_cache_and_earlier_writes() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            add(None, "original").into(),
            view(None).into(),
            Truncate {
                collection: "User".into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"remove","path":"/User"}]"#.into(),
                ..Default::default()
            }
            .into(),
            AddCollection {
                sdl: "type Earlier { name: String }".into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            AddDoc {
                txn: Some(0),
                collection: "Earlier".into(),
                doc_map: Some(json!({"name": "keep"})),
                ..Default::default()
            }
            .into(),
            refresh_in_txn_expected_to_fail().into(),
            read_at(Some(0), "AfterFailure", &["original"]).into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            read_at(None, "AfterCommit", &["original"]).into(),
            Request {
                request: "{ Earlier { name } }".into(),
                expected_data: json!({"Earlier": [{"name": "keep"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

fn refresh_in_txn_expected_to_fail() -> RefreshViews {
    RefreshViews {
        txn: Some(0),
        expected_error: Some("collection not found".into()),
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions")]
fn failed_refresh_in_txn_leaves_a_visible_action() {
    let actions = || ListActions {
        expected_data: json!({"actions": [m::object(json!({
            "CollectionID": "bafyreihsteqa43456nvq2wqaiowf7kknoxufiokwcc3cz5lt4aeiransnu",
            "Action": 2,
            "Status": 2,
            "Subject": "",
            "Reason": m::substring("collection not found"),
        }))]}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            view(None).into(),
            PatchCollection {
                patch: r#"[{"op":"remove","path":"/User"}]"#.into(),
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            refresh_in_txn_expected_to_fail().into(),
            actions().into(),
            TxnDiscard {
                txn: 0,
                ..Default::default()
            }
            .into(),
            actions().into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("go.collection.refresh_actions")]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions")]
fn autocommit_add_view_completes_its_refresh_action() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            source().into(),
            add(None, "original").into(),
            ListActions {
                listen: true,
                ..Default::default()
            }
            .into(),
            view(None).into(),
            Wait {
                expected_action: Some(ExpectedAction {
                    collection_id: "bafyreihsteqa43456nvq2wqaiowf7kknoxufiokwcc3cz5lt4aeiransnu"
                        .into(),
                    action: 2,
                    status: 3,
                }),
                ..Default::default()
            }
            .into(),
            read(None, &["original"]).into(),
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

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization.actions")]
fn failed_autocommit_add_view_leaves_a_visible_action() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            source().into(),
            PatchCollection {
                patch: r#"[{"op":"remove","path":"/User"}]"#.into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "User { name }".into(),
                sdl: "type UserView @materialized(if: true) { name: String }".into(),
                expected_error: Some("collection not found".into()),
                ..Default::default()
            }
            .into(),
            ListActions {
                expected_data: json!({"actions": [m::object(json!({
                    "Action": 2,
                    "Status": 2,
                    "Subject": "",
                    "Reason": m::substring("collection not found"),
                }))]}),
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ UserView { name } }".into(),
                expected_error: Some(r#"Cannot query field "UserView" on type "Query"."#.into()),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn downsample_bootstrap_sees_a_source_created_in_the_transaction() {
    let rollup = |txn, name| AddView {
        txn,
        query: "Metric { ts value }".into(),
        sdl: format!(
            r#"type {name} @downsample(interval: "1s", timeField: "ts") {{
            source_doc_id: String source_height: Int
            window_start: DateTime window_end: DateTime count: Int sum: Int
        }}"#
        )
        .into(),
        ..Default::default()
    };

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            TxnBegin::default().into(),
            AddCollection {
                txn: Some(0),
                sdl: "type Metric { ts: DateTime value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                txn: Some(0),
                collection: "Metric".into(),
                doc_map: Some(json!({"ts": "2020-01-01T00:00:00Z", "value": 7})),
                ..Default::default()
            }
            .into(),
            rollup(Some(0), "Rollup").into(),
            Request {
                txn: Some(0),
                request: "{ Rollup { count sum } }".into(),
                expected_data: json!({"Rollup": [{"count": 1, "sum": 7}]}),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Rollup { count sum } }".into(),
                expected_data: json!({"Rollup": [{"count": 1, "sum": 7}]}),
                ..Default::default()
            }
            .into(),
            rollup(None, "AutoRollup").into(),
            Request {
                request: "{ AutoRollup { count sum } }".into(),
                expected_data: json!({"AutoRollup": [{"count": 1, "sum": 7}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn a_downsample_added_in_the_transaction_checks_its_later_source_writes() {
    let update = |ts: &str, value: i64| UpdateDoc {
        txn: Some(0),
        collection: "Metric".into(),
        doc_id: Text::reference("sample"),
        doc_map: json!({"ts": ts, "value": value}),
        ..Default::default()
    };

    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Metric { ts: DateTime value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Metric".into(),
                doc_map: Some(json!({"ts": "2020-01-01T00:00:00.100Z", "value": 7})),
                common: Common {
                    capture: captures([("sample", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            AddView {
                txn: Some(0),
                query: "Metric { ts value }".into(),
                sdl: r#"type Rollup @downsample(interval: "1s", timeField: "ts") {
                    source_doc_id: String source_height: Int
                    window_start: DateTime window_end: DateTime count: Int sum: Int
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                expected_error: Some(
                    "late data is not accepted for downsample source 'Metric'".into(),
                ),
                ..update("2020-01-01T00:00:00.200Z", 9)
            }
            .into(),
            // The sample rewritten as it stands is a new sample too: only the
            // downsample this transaction added makes `Metric` a source here.
            UpdateDoc {
                expected_error: Some(
                    "late data is not accepted for downsample source 'Metric'".into(),
                ),
                ..update("2020-01-01T00:00:00.100Z", 7)
            }
            .into(),
            UpdateDoc {
                expected_error: Some(
                    "downsample source 'Metric': 'ts' and 'value' must be updated together".into(),
                ),
                txn: Some(0),
                collection: "Metric".into(),
                doc_id: Text::reference("sample"),
                doc_map: json!({"value": 11}),
                ..Default::default()
            }
            .into(),
            update("2020-01-01T00:00:02Z", 9).into(),
            Request {
                txn: Some(0),
                request: "{ Metric { value } Rollup { count sum } }".into(),
                expected_data: json!({
                    "Metric": [{"value": 9}],
                    "Rollup": [{"count": 1, "sum": 7}],
                }),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Metric { value } }".into(),
                expected_data: json!({"Metric": [{"value": 9}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn a_downsample_patched_off_in_the_transaction_stops_checking_source_writes() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Metric { ts: DateTime value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Metric".into(),
                doc_map: Some(json!({"ts": "2020-01-01T00:00:00.100Z", "value": 7})),
                common: Common {
                    capture: captures([("sample", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            AddView {
                txn: Some(0),
                query: "Metric { ts value }".into(),
                sdl: r#"type Rollup @downsample(interval: "1s", timeField: "ts") {
                    source_doc_id: String source_height: Int
                    window_start: DateTime window_end: DateTime count: Int sum: Int
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"[{"op":"remove","path":"/Rollup/DownsampleInterval"},{"op":"remove","path":"/Rollup/DownsampleTimeField"},{"op":"add","path":"/Rollup/Fields/-","value":{"Name":"extra","Kind":"String"}}]"#.into(),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                txn: Some(0),
                collection: "Metric".into(),
                doc_id: Text::reference("sample"),
                doc_map: json!({"ts": "2020-01-01T00:00:00.200Z", "value": 9}),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            Request {
                request: "{ Metric { value } }".into(),
                expected_data: json!({"Metric": [{"value": 9}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.atomic_materialization")]
fn a_downsample_patched_back_on_in_the_transaction_checks_source_writes() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Metric { ts: DateTime value: Int }".into(),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Metric".into(),
                doc_map: Some(json!({"ts": "2020-01-01T00:00:00.100Z", "value": 7})),
                common: Common {
                    capture: captures([("sample", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            TxnBegin::default().into(),
            AddView {
                txn: Some(0),
                query: "Metric { ts value }".into(),
                sdl: r#"type Rollup @downsample(interval: "1s", timeField: "ts") {
                    source_doc_id: String source_height: Int
                    window_start: DateTime window_end: DateTime count: Int sum: Int
                }"#
                .into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"[{"op":"remove","path":"/Rollup/DownsampleInterval"},{"op":"remove","path":"/Rollup/DownsampleTimeField"}]"#.into(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                txn: Some(0),
                patch: r#"[{"op":"add","path":"/Rollup/DownsampleInterval","value":"1s"},{"op":"add","path":"/Rollup/DownsampleTimeField","value":"ts"}]"#.into(),
                ..Default::default()
            }
            .into(),
            UpdateDoc {
                expected_error: Some(
                    "downsample source 'Metric': 'ts' and 'value' must be updated together".into(),
                ),
                txn: Some(0),
                collection: "Metric".into(),
                doc_id: Text::reference("sample"),
                doc_map: json!({"value": 11}),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
