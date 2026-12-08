//! A filter-based update that finds its candidates through an
//! index decides only on the documents its whole filter matches. The index
//! may name documents the rest of the filter rejects: a concurrent write of
//! one of those commits beside the update, while a concurrent change that
//! takes a matched document out of the filter still fails its commit.

use integration_test::actions::{Actions, AddCollection, Request, TxnBegin, TxnCommit};
use integration_test::m;
use integration_test::test_case::TestCase;
use serde_json::json;

const CONFLICT: &str = "transaction conflict. Please retry";
const RUNS: &str = "type Run { owner: String @index runId: String state: String note: String }";
const WRITERS: usize = 16;

fn collection() -> Actions {
    AddCollection {
        sdl: RUNS.into(),
        ..Default::default()
    }
    .into()
}

fn request(request: &str, expected: serde_json::Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

fn in_txn(txn: usize, request: &str) -> Actions {
    Request {
        request: request.into(),
        txn: Some(txn),
        ..Default::default()
    }
    .into()
}

fn commit(txn: usize, error: Option<&str>) -> Actions {
    TxnCommit {
        txn,
        expected_error: error.map(str::to_owned),
        ..Default::default()
    }
    .into()
}

/// `count` runs `r00`, `r01`, ... of one owner, each in `state`.
fn runs(count: usize, state: &str) -> Actions {
    let inputs: Vec<String> = (0..count)
        .map(|run| format!(r#"{{owner: "o", runId: "r{run:02}", state: "{state}"}}"#))
        .collect();
    request(
        &format!(
            "mutation {{ add_Run(input: [{}]) {{ _docID }} }}",
            inputs.join(", ")
        ),
        json!({ "add_Run": m::length(count as u64) }),
    )
}

/// The filter every writer shares but for its own run: the index on `owner`
/// names every run, and `runId` and `state` reject all but one.
fn own_running(run: usize) -> String {
    format!(r#"{{owner: {{_eq: "o"}}, runId: {{_eq: "r{run:02}"}}, state: {{_eq: "running"}}}}"#)
}

fn stored(expected: serde_json::Value) -> Actions {
    request(
        "query { Run(order: {runId: ASC}) { runId state note } }",
        json!({ "Run": expected }),
    )
}

fn each_run(count: usize, state: &str) -> serde_json::Value {
    (0..count)
        .map(|run| json!({ "runId": format!("r{run:02}"), "state": state, "note": null }))
        .collect()
}

/// Two writers each finish their own run; the other's run is a candidate
/// the filter rejects, so both commit.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn two_indexed_filter_updates_of_different_documents_both_commit() {
    let finish = |run| {
        format!(
            r#"mutation {{ update_Run(filter: {}, input: {{state: "done"}}) {{ runId }} }}"#,
            own_running(run)
        )
    };
    TestCase::from_actions(vec![
        collection(),
        runs(2, "running"),
        TxnBegin::default().into(),
        TxnBegin::default().into(),
        in_txn(0, &finish(0)),
        in_txn(1, &finish(1)),
        commit(0, None),
        commit(1, None),
        stored(each_run(2, "done")),
    ])
    .execute();
}

/// Sixteen open transactions each finish a different run of one owner, and
/// every one commits.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn indexed_filter_updates_of_different_documents_all_commit() {
    let mut actions = vec![collection(), runs(WRITERS, "running")];
    actions.extend((0..WRITERS).map(|_| TxnBegin::default().into()));
    actions.extend((0..WRITERS).map(|run| {
        in_txn(
            run,
            &format!(
                r#"mutation {{ update_Run(filter: {}, input: {{state: "done"}}) {{ runId }} }}"#,
                own_running(run)
            ),
        )
    }));
    actions.extend((0..WRITERS).map(|run| commit(run, None)));
    actions.push(stored(each_run(WRITERS, "done")));
    TestCase::from_actions(actions).execute();
}

/// A concurrent change of a field the filter compares, though the index
/// does not hold it, takes the matched run out of the filter: the update
/// decided on it, so its commit fails.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_matched_document_that_stops_matching_fails_an_indexed_filter_update() {
    TestCase::from_actions(vec![
        collection(),
        runs(2, "running"),
        TxnBegin::default().into(),
        in_txn(
            0,
            &format!(
                r#"mutation {{ update_Run(filter: {}, input: {{note: "seen"}}) {{ runId }} }}"#,
                own_running(0)
            ),
        ),
        request(
            r#"mutation { update_Run(filter: {runId: {_eq: "r00"}}, input: {state: "cancelled"}) { runId } }"#,
            json!({ "update_Run": [{ "runId": "r00" }] }),
        ),
        commit(0, Some(CONFLICT)),
        stored(json!([
            { "runId": "r00", "state": "cancelled", "note": null },
            { "runId": "r01", "state": "running", "note": null },
        ])),
    ])
    .execute();
}

/// A concurrent delete of the matched run fails the update's commit too.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_matched_document_deleted_concurrently_fails_an_indexed_filter_update() {
    TestCase::from_actions(vec![
        collection(),
        runs(2, "running"),
        TxnBegin::default().into(),
        in_txn(
            0,
            &format!(
                r#"mutation {{ update_Run(filter: {}, input: {{note: "seen"}}) {{ runId }} }}"#,
                own_running(0)
            ),
        ),
        request(
            r#"mutation { delete_Run(filter: {runId: {_eq: "r00"}}) { runId } }"#,
            json!({ "delete_Run": [{ "runId": "r00" }] }),
        ),
        commit(0, Some(CONFLICT)),
        stored(json!([{ "runId": "r01", "state": "running", "note": null }])),
    ])
    .execute();
}

/// A run that starts matching after the update read its candidates is not
/// one the update decided on, as with a filter no index answers: the update
/// commits for the runs it matched and leaves the new match as it is.
#[test]
#[mantra_macros::req_test("defra.index.update.filter-through-index")]
fn a_document_that_starts_matching_is_left_out_of_an_indexed_filter_update() {
    let note_running = |filter: &str| {
        format!(
            r#"mutation {{ update_Run(filter: {{{filter}state: {{_eq: "running"}}}}, input: {{note: "seen"}}) {{ runId }} }}"#
        )
    };
    let start = request(
        r#"mutation { update_Run(filter: {runId: {_eq: "r01"}}, input: {state: "running"}) { runId } }"#,
        json!({ "update_Run": [{ "runId": "r01" }] }),
    );
    let queued_then_running = || {
        vec![
            collection(),
            runs(2, "queued"),
            request(
                r#"mutation { update_Run(filter: {runId: {_eq: "r00"}}, input: {state: "running"}) { runId } }"#,
                json!({ "update_Run": [{ "runId": "r00" }] }),
            ),
            TxnBegin::default().into(),
        ]
    };
    let after = stored(json!([
        { "runId": "r00", "state": "running", "note": "seen" },
        { "runId": "r01", "state": "running", "note": null },
    ]));
    for filter in [r#"owner: {_eq: "o"}, "#, ""] {
        let mut actions = queued_then_running();
        actions.extend([
            in_txn(0, &note_running(filter)),
            start.clone(),
            commit(0, None),
            after.clone(),
        ]);
        TestCase::from_actions(actions).execute();
    }
}
