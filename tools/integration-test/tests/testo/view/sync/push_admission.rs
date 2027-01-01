//! A view-only peer admits the versions producers push to it
//! (`defra.view.sync.admission`): competing versions of one group from two
//! producers leave it serving the one the head choice picks, whichever
//! arrives first, and a version too large to push inline is fetched a page
//! at a time and served only once whole.
//!
//! db0 and db1 each maintain `UserView` over their own `User`, both holding
//! the same `John`, so the group is one; db2 holds no `User` and switches to
//! the view by pull, then takes what db0 and db1 push to it as replicators.
//! A producer sends its pushes in commit order and each, following a version
//! db2 holds, is admitted before it is answered, so once db2 serves a later group of a producer's, every
//! earlier push of that producer was admitted.

use integration_test::actions::{
    view_status_field as field, Actions, AddCollection, AddDoc, AddView, AddViewToSync,
    ConnectPeers, ExpectViewStatus, GetCollections, NewNode, ReceiveView, RefreshViews, Request,
    StallVersions, UpdateDoc, ViewBuildStatus, WaitForGroupHeads, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::slow_view_build;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The clients that can carry a document past the inline push budget: the
/// CLI takes a document as one command-line argument, which the operating
/// system caps far below it.
const LARGE_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp];

/// How long a pushed version, or a view-only peer's first switch, may take.
const ADMIT_MILLIS: u64 = 30_000;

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

fn users(node: &str) -> Actions {
    AddCollection {
        sdl: "type User { name: String }".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node` creates the user `name`, its docID captured as `capture`.
fn user(node: &str, name: &str, capture: &str) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// `node` renames the user captured as `doc` to `name`.
fn rename(node: &str, doc: &str, name: &str) -> Actions {
    UpdateDoc {
        collection: "User".into(),
        doc_id: Text::reference(doc),
        doc_map: json!({"name": name}),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn connect(from: &str, to: &str) -> Actions {
    ConnectPeers {
        target: to.into(),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// `node` takes db0's definition of `UserView`.
fn receive(node: &str) -> Actions {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `from` replicates `UserView` to db2.
fn replicate(from: &str) -> Actions {
    AddViewToSync {
        view: "UserView".into(),
        replicator: Some("db2".into()),
        common: on(from),
        ..Default::default()
    }
    .into()
}

/// `node`'s build of `UserView` completed.
fn built(node: &str) -> Actions {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status: ViewBuildStatus::NotListed,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// `node` refreshes its views and its build completes, writing a version of
/// each changed group, which it pushes.
fn refresh(node: &str) -> [Actions; 2] {
    [
        RefreshViews {
            common: on(node),
            ..Default::default()
        }
        .into(),
        built(node),
    ]
}

fn rows(names: &[&str]) -> serde_json::Value {
    json!({
        "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
    })
}

/// `node`'s view comes to return `names`.
fn comes_to_serve(node: &str, names: &[&str]) -> Actions {
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: rows(names),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(ADMIT_MILLIS),
                ..Default::default()
            }),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// `node`'s view lists `count` groups whose versions compete.
fn split_groups(node: &str, count: u64) -> Actions {
    ExpectViewStatus {
        view: "UserView".into(),
        status: [(field::SPLIT_GROUPS.to_owned(), json!(count))].into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0 and db1 maintain `UserView`, both over the same `John`; db2 is a
/// view-only peer serving it, replicated to by both.
fn setup() -> Vec<Actions> {
    let mut actions = pulled();
    actions.extend([replicate("db0"), replicate("db1")]);
    actions
}

/// [`setup`] before db0 and db1 replicate the view to db2, which serves what
/// it pulled.
fn pulled() -> Vec<Actions> {
    vec![
        node("db0"),
        node("db1"),
        node("db2"),
        users("db0"),
        users("db1"),
        user("db0", "John", "john"),
        user("db1", "John", "john1"),
        AddView {
            query: "User { name }".into(),
            sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some("UserView".into()),
            filtered: true,
            common: Common {
                capture: captures([("view", "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        built("db0"),
        connect("db0", "db1"),
        connect("db0", "db2"),
        connect("db1", "db2"),
        receive("db1"),
        built("db1"),
        receive("db2"),
        comes_to_serve("db2", &["John"]),
    ]
}

/// db0 renames `John` twice, refreshing after each: its versions follow each
/// other, the last two steps along the group's history.
fn db0_writes() -> Vec<Actions> {
    let mut actions = vec![rename("db0", "john", "Jon")];
    actions.extend(refresh("db0"));
    actions.push(rename("db0", "john", "Jonathan"));
    actions.extend(refresh("db0"));
    actions
}

/// db1 renames `John` once and refreshes: its version competes with db0's
/// first one, one step along. Then it adds `Zed` and refreshes again, a
/// later push db2 can be seen to have admitted.
fn db1_writes() -> Vec<Actions> {
    let mut actions = vec![rename("db1", "john1", "Johnny")];
    actions.extend(refresh("db1"));
    actions.push(user("db1", "Zed", "zed"));
    actions.extend(refresh("db1"));
    actions
}

fn run(id: &'static str, clients: &'static [ClientType], actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(clients),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// db1's version arrives first: db2 serves it, then db0's two versions
/// arrive and db2 serves db0's last one, the furthest along.
#[test]
#[mantra_macros::req_test("defra.view.sync.merge.head_choice")]
#[mantra_macros::req_test("defra.view.sync.admission.existence")]
#[mantra_macros::req_test("defra.view.sync.push.replicator")]
fn competing_pushes_serve_the_head_choice_when_the_lagging_one_arrives_first() {
    let mut actions = setup();
    actions.extend(db1_writes());
    actions.push(comes_to_serve("db2", &["Johnny", "Zed"]));
    actions.extend(db0_writes());
    actions.push(comes_to_serve("db2", &["Jonathan", "Zed"]));
    run(integration_test::scenario_id!(), RUST_CLIENTS, actions);
}

/// db0's two versions arrive first, then db1's competing one: db2 keeps
/// serving db0's last version, the same one as when db1's came first.
#[test]
#[mantra_macros::req_test("defra.view.sync.merge.head_choice")]
#[mantra_macros::req_test("defra.view.sync.admission.existence")]
#[mantra_macros::req_test("defra.view.sync.push.replicator")]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn competing_pushes_serve_the_head_choice_when_the_lagging_one_arrives_last() {
    let mut actions = setup();
    actions.extend(db0_writes());
    actions.push(comes_to_serve("db2", &["Jonathan"]));
    actions.extend(db1_writes());
    actions.push(comes_to_serve("db2", &["Jonathan", "Zed"]));
    actions.push(split_groups("db2", 1));
    run(integration_test::scenario_id!(), RUST_CLIENTS, actions);
}

/// db2 receives two competing versions of `John`'s group, then gains the
/// source, its copy of the document the one the losing version was computed
/// from. Its refresh completes: it writes nothing and goes on serving the head
/// choice, since the winner records a change db2 never received.
#[test]
#[mantra_macros::req_test("defra.view.sync.merge.adds_something")]
#[mantra_macros::req_test("defra.view.sync.merge.head_choice")]
fn a_refresh_whose_output_is_a_losing_version_completes() {
    let heads = |heads| -> Actions {
        WaitForGroupHeads {
            view: "UserView".into(),
            heads,
            common: on("db2"),
            ..Default::default()
        }
        .into()
    };
    let mut actions = setup();
    actions.extend(db0_writes());
    actions.push(comes_to_serve("db2", &["Jonathan"]));
    actions.push(rename("db1", "john1", "Johnny"));
    actions.extend(refresh("db1"));
    actions.push(heads(2));
    actions.extend([
        users("db2"),
        user("db2", "John", "john2"),
        rename("db2", "john2", "Johnny"),
    ]);
    actions.extend(refresh("db2"));
    actions.push(comes_to_serve("db2", &["Jonathan"]));
    run(integration_test::scenario_id!(), LARGE_CLIENTS, actions);
}

/// A version whose item passes the inline budget is pushed with its header
/// alone; db2 fetches its item from db0 and serves it once it is local, and
/// serves the group's earlier output until then.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.large_version")]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
fn a_version_past_the_inline_budget_is_fetched_and_served_whole() {
    let large = "L".repeat(1024 * 1024 + 1024);
    let mut actions = setup();
    actions.push(rename("db0", "john", &large));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &[large.as_str()]));
    run(integration_test::scenario_id!(), LARGE_CLIENTS, actions);
}

/// A peer announces more large versions than db2 fetches at once and answers
/// no fetch of them. They keep no other sender's version out: db0's is
/// fetched and served while they wait.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.fair_fetch")]
fn a_peer_that_answers_no_fetch_keeps_no_other_senders_version_out() {
    let large = "L".repeat(1024 * 1024 + 1024);
    let mut actions = setup();
    actions.push(
        StallVersions {
            view: "UserView".into(),
            versions: 32,
            fetches: 4,
            common: on("db2"),
        }
        .into(),
    );
    actions.push(rename("db0", "john", &large));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &[large.as_str()]));
    run(
        integration_test::scenario_id!(),
        &[ClientType::InProcess],
        actions,
    );
}

/// A version whose one item, of 5 MiB, passes the old 4 MiB group reply
/// limit: db2 fetches it alone, in a page of its own, and serves it.
#[test]
#[mantra_macros::req_test("defra.view.sync.pull.large_items")]
fn a_pushed_item_of_five_mib_is_fetched_alone_and_served() {
    let large = "L".repeat(5 * 1024 * 1024);
    let mut actions = setup();
    actions.push(rename("db0", "john", &large));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &[large.as_str()]));
    run(integration_test::scenario_id!(), LARGE_CLIENTS, actions);
}

/// The versions of one build of a refresh are sent once every build of it is
/// done: `LateData`'s takes seconds, and db2 still gets the item it has to
/// ask db0 for.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.build")]
#[mantra_macros::req_test("defra.view.sync.push.large_version")]
fn a_large_version_written_while_another_view_builds_is_served() {
    let large = "L".repeat(1024 * 1024 + 1024);
    let directory = tempfile::tempdir().unwrap();
    let mut actions = setup();
    // One worker builds and the other answers db2.
    actions[0] = NewNode {
        network: true,
        workers: Some(2),
        common: on("db0"),
        ..Default::default()
    }
    .into();
    actions.push(
        AddCollection {
            sdl: "type Slow { value: Int }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    );
    actions.extend(slow_view_build::add_lens(directory.path(), on("db0")));
    actions.extend([
        AddView {
            query: "Slow { value }".into(),
            // A name whose definition sorts after `UserView`'s: a refresh
            // builds its views in that order.
            sdl: "type LateData { value: Int }".into(),
            transform_cid: slow_view_build::transform(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        slow_view_build::add_documents("Slow", on("db0")),
        rename("db0", "john", &large),
    ]);
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &[large.as_str()]));
    run(integration_test::scenario_id!(), LARGE_CLIENTS, actions);
}

/// db0 writes a version before it replicates the view to db2, so the version
/// it pushes next follows one db2 never received: db2 takes it, fetches that
/// history in the background and comes to serve the pushed version, and then
/// the one that follows it.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.large_version")]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn a_push_whose_history_was_never_received_is_served() {
    let mut actions = pulled();
    actions.push(rename("db0", "john", "Jon"));
    actions.extend(refresh("db0"));
    actions.push(replicate("db0"));
    actions.push(rename("db0", "john", "Jonathan"));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &["Jonathan"]));
    actions.push(rename("db0", "john", "Johnny"));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &["Johnny"]));
    run(integration_test::scenario_id!(), RUST_CLIENTS, actions);
}

/// The version pushed after one db2 never received replaces the one db2
/// serves, since db2 fetches the header between them: the group is not split.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn a_push_whose_history_was_never_received_replaces_what_it_follows() {
    let mut actions = pulled();
    actions.push(rename("db0", "john", "Jon"));
    actions.extend(refresh("db0"));
    actions.push(replicate("db0"));
    actions.push(rename("db0", "john", "Jonathan"));
    actions.extend(refresh("db0"));
    actions.push(comes_to_serve("db2", &["Jonathan"]));
    actions.push(
        WaitForGroupHeads {
            view: "UserView".into(),
            heads: 1,
            common: on("db2"),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), LARGE_CLIENTS, actions);
}
