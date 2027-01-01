//! What a pull takes from a peer that is no defra node: a peer that names a
//! history and answers with junk is not followed for as long as it goes on
//! (`defra.view.sync.admission.ancestry_fetch`), and an item no query could
//! return is not taken (`defra.view.sync.admission.invalid`).

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, DisconnectPeers,
    ExpectForgedHistoryTaken, ExpectPushUnanswered, NewNode, ReceiveView, Request,
    ServeForgedHistory, SyncDocs, WaitForGroupHeads,
};
use integration_test::hostile::view_peer::{ForgedHistory, ForgedValue};
use integration_test::scenario::{Common, Eventually};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

/// What a pull's history may take: the limit, and the reply that passes it.
const HISTORY_BYTES: usize = (64 + 16) << 20;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        network: true,
        common: on(name),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn a_pull_stops_taking_a_history_of_junk() {
    let mut actions = offered(ForgedHistory::Junk(12), None, true);
    actions.push(
        ExpectForgedHistoryTaken {
            at_most_bytes: HISTORY_BYTES,
            common: on("db1"),
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// An output holding a byte string has no JSON to return: the item is
/// invalid, and the view goes on returning what it held.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.invalid")]
fn a_pulled_item_holding_a_byte_string_is_not_taken() {
    let mut actions = refused(ForgedHistory::Junk(0), ForgedValue::ByteString);
    actions.push(serves_john());
    run(integration_test::scenario_id!(), actions);
}

/// The same for an output holding a link to a block.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.invalid")]
fn a_pulled_item_holding_a_link_is_not_taken() {
    let mut actions = refused(ForgedHistory::Junk(0), ForgedValue::Link);
    actions.push(serves_john());
    run(integration_test::scenario_id!(), actions);
}

/// The same for an output holding more values than one may, a megabyte or two
/// that would take hundreds to read back.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.item_values")]
fn a_pulled_item_holding_too_many_values_is_not_taken() {
    let mut actions = refused(ForgedHistory::Junk(0), ForgedValue::TooManyValues);
    actions.push(serves_john());
    run(integration_test::scenario_id!(), actions);
}

/// A version naming one more previous version than a header may is refused,
/// and nothing of the history it names is asked for.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.parents_limit")]
fn a_version_naming_too_many_previous_versions_is_not_taken() {
    let mut actions = refused(ForgedHistory::Junk(1_025), ForgedValue::Text);
    actions.push(serves_john());
    run(integration_test::scenario_id!(), actions);
}

/// The version a peer offers follows the one db1 holds, but only past more
/// previous versions than db1 looks at, so db1 keeps both and serves the newer.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.comparison_limit")]
fn a_version_with_too_wide_a_history_is_kept_beside_the_one_it_follows() {
    kept_beside(integration_test::scenario_id!(), ForgedHistory::Wide);
}

/// The same for a version that follows the one db1 holds only through a
/// version of another group, which no real history has.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.history_of_group")]
fn a_version_whose_history_runs_through_another_group_is_kept_beside_the_one_held() {
    kept_beside(integration_test::scenario_id!(), ForgedHistory::OtherGroup);
}

/// A push listing more items than a version pushed with its items can have is
/// dropped while it is read, so it is given no answer.
#[test]
#[mantra_macros::req_test("defra.view.sync.messages_limited")]
fn a_push_listing_too_many_items_is_not_read() {
    let mut actions = received();
    actions.extend([
        ExpectPushUnanswered {
            view: "UserView".into(),
            items: 20_000,
            common: on("db1"),
        }
        .into(),
        serves_john(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// db1 serves the `Fred` a peer offers with `history`, and keeps the version
/// it held as a current one.
fn kept_beside(id: &'static str, history: ForgedHistory) {
    let mut actions = offered(history, Some(ForgedValue::Text), true);
    actions.extend([
        serves("Fred"),
        WaitForGroupHeads {
            view: "UserView".into(),
            heads: 2,
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    run(id, actions);
}

fn serves_john() -> Actions {
    serves("John")
}

/// db1's view returns `name`.
fn serves(name: &str) -> Actions {
    Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({"UserView": [{"name": name}]}),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..on("db1")
        },
        ..Default::default()
    }
    .into()
}

/// db1, a view-only peer serving `John`, has pulled `UserView` from a peer
/// offering a forged version of its group that db1 refuses, which leaves the
/// pull incomplete.
fn refused(history: ForgedHistory, value: ForgedValue) -> Vec<Actions> {
    offered(history, Some(value), false)
}

/// The same, for a version db1 takes when `taken`: one naming `history`, its
/// output holding `value` when there is one.
fn offered(history: ForgedHistory, value: Option<ForgedValue>, taken: bool) -> Vec<Actions> {
    let mut actions = received();
    actions.extend([
        ServeForgedHistory {
            view: "UserView".into(),
            history,
            value,
            common: on("db1"),
        }
        .into(),
        SyncDocs {
            collection: "UserView".into(),
            expected_error: (!taken).then(|| "timeout while syncing doc".into()),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// db1, a view-only peer, has pulled `UserView` from db0, which has left.
fn received() -> Vec<Actions> {
    vec![
        node("db0"),
        node("db1"),
        AddCollection {
            sdl: "type User { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name": "John"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db0".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        ReceiveView {
            from: "db0".into(),
            view: "UserView".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        serves_john(),
        DisconnectPeers {
            targets: vec!["db0".into()],
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}
