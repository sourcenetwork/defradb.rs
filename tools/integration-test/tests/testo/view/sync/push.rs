//! Pushing view versions (`defra.view.sync.push`): a producer pushes each
//! version a refresh writes to every replicator whose collections include
//! the view, once the page that wrote it commits. A receiver answers with
//! the first refusal that applies, the sender counts each refusal, and a
//! view that is not eligible on the sender is never sent.
//!
//! A view-only peer takes a push and admits it; what it then serves is
//! covered in `push_admission`.

use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddReplicator, AddView, AddViewToSync,
    ConnectPeers, ExpectHeldViewPushes, ExpectLog, ExpectViewPushRefused, GetCollections,
    HoldViewPushes, ListReplicators, NewNode, ReceiveView, RefreshViews, Request, Truncate,
    UpdateDoc, ViewBuildStatus, ViewGrouping, ViewPushRefusal, ViewSyncRefusal, WaitForViewBuild,
};
use integration_test::failing_view_build;
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use integration_test::USER_ACP_POLICY;
use serde_json::json;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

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

fn users(node: &str, sdl: impl Into<Text>) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn user(node: &str, name: &str) -> Actions {
    AddDoc {
        collection: "User".into(),
        doc_map: Some(json!({"name": name})),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0's `UserView` over `User { name }`, its collection ID captured as
/// `view`, once its first build completed.
fn user_view() -> [Actions; 3] {
    [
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
        built(),
    ]
}

/// db0's build of `UserView` completed.
fn built() -> Actions {
    WaitForViewBuild {
        collection_id: Text::reference("view"),
        status: ViewBuildStatus::NotListed,
        common: on("db0"),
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

/// `node` takes db0's definition of `UserView` from db0.
fn receive(node: &str) -> Actions {
    ReceiveView {
        from: "db0".into(),
        view: "UserView".into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0 replicates `UserView` to `target`.
fn replicate(target: &str) -> Actions {
    AddViewToSync {
        view: "UserView".into(),
        replicator: Some(target.into()),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

/// A refresh of db0's views, once its build completed.
fn refresh() -> [Actions; 2] {
    [
        RefreshViews {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        built(),
    ]
}

/// db0's pushes of `UserView` to `receiver` refused with `reason` number
/// `count`.
fn refused(receiver: &str, reason: ViewPushRefusal, count: u64) -> Actions {
    ExpectViewPushRefused {
        view: "UserView".into(),
        receiver: receiver.into(),
        reason,
        count,
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

fn served(node: &str, names: &[&str]) -> Actions {
    Request {
        request: "query { UserView(order: {name: ASC}) { name } }".into(),
        expected_data: json!({
            "UserView": names.iter().map(|name| json!({"name": name})).collect::<Vec<_>>()
        }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// db0 maintains `UserView` over its `User` (John); db1 maintains db0's
/// definition of it over its own `User` (Alice).
fn two_producers() -> Vec<Actions> {
    let mut actions = vec![
        node("db0"),
        node("db1"),
        users("db0", "type User { name: String }"),
        user("db0", "John"),
    ];
    actions.extend(user_view());
    actions.extend([
        users("db1", "type User { name: String }"),
        user("db1", "Alice"),
        connect("db0", "db1"),
        receive("db1"),
    ]);
    actions
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// A push to a node that maintains the view is refused with
/// `ViewMaintainedHere` and counted, and each later version's refusal counts
/// again; the receiver serves only what its own documents give. A
/// view-only peer replicated to alongside it refuses nothing.
#[test]
#[mantra_macros::req_test("defra.view.sync.push")]
#[mantra_macros::req_test("defra.view.sync.push.replicator")]
#[mantra_macros::req_test("defra.view.sync.push.refusal")]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn a_push_to_another_producer_is_refused_and_counted_and_a_view_only_peer_refuses_none() {
    let mut actions = two_producers();
    actions.extend([
        node("db2"),
        connect("db0", "db2"),
        receive("db2"),
        replicate("db1"),
        replicate("db2"),
        user("db0", "Fred"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 1),
        user("db0", "Bob"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 2),
        refused("db2", ViewPushRefusal::ViewNotSyncable, 0),
        refused("db2", ViewPushRefusal::ViewMaintainedHere, 0),
        refused("db2", ViewPushRefusal::ViewDefinitionNotServed, 0),
        refused("db2", ViewPushRefusal::ViewBlockInvalid, 0),
        served("db1", &["Alice"]),
        served("db0", &["Bob", "Fred", "John"]),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A push to a node on which the view is not eligible, because its `User`
/// has a policy there, is refused with `ViewNotSyncable`, which comes before
/// `ViewMaintainedHere`.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.refusal")]
#[mantra_macros::req_test("defra.view.sync.eligibility.own_definitions")]
fn a_push_to_a_node_whose_source_has_a_policy_is_refused_as_not_syncable() {
    let mut actions = vec![
        node("db0"),
        node("db1"),
        users("db0", "type User { name: String }"),
        user("db0", "John"),
    ];
    actions.extend(user_view());
    actions.extend([
        AddDACPolicy {
            policy: USER_ACP_POLICY.into(),
            expected_data: json!({ "policyID": m::nonempty_string() }),
            common: Common {
                identity_seed: Some(1),
                capture: captures([("policy", "/policyID")]),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        users(
            "db1",
            Text::concat([
                Text::from(r#"type User @policy(id: ""#),
                Text::reference("policy"),
                Text::from(r#"", resource: "users") { name: String }"#),
            ]),
        ),
        connect("db0", "db1"),
        receive("db1"),
        replicate("db1"),
        user("db0", "Fred"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db1", ViewPushRefusal::ViewNotSyncable, 1),
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 0),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A truncated view is not eligible. The refresh that ends the truncation
/// clears the mark as it completes, so the versions it wrote are sent then,
/// and so are the next refresh's. A receiver that holds no definition of the
/// view refuses with `ViewDefinitionNotServed`.
///
/// db3 is a replicator only from the second refresh on, once every push of the
/// first was answered, so it refuses only the second's version.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.truncated")]
#[mantra_macros::req_test("defra.view.sync.push.build")]
#[mantra_macros::req_test("defra.view.sync.push.not_served")]
fn the_refresh_that_ends_a_truncation_sends_and_a_receiver_without_the_view_does_not_serve_it() {
    let mut actions = two_producers();
    actions.extend([
        node("db3"),
        connect("db0", "db3"),
        replicate("db1"),
        Truncate {
            collection: "UserView".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        user("db0", "Fred"),
    ]);
    actions.extend(refresh());
    actions.extend([
        // John's and Fred's versions.
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 2),
        replicate("db3"),
        user("db0", "Bob"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db3", ViewPushRefusal::ViewDefinitionNotServed, 1),
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 3),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// The versions one refresh writes are sent once every build of it is done.
/// `Failing`'s build fails, so `UserView`, built before it, keeps serving what
/// it served, and nothing of its build is sent; the next refresh's version is.
#[test]
#[mantra_macros::req_test("defra.view.sync.push")]
#[mantra_macros::req_test("defra.view.generation.failed_build")]
fn a_refresh_that_fails_sends_none_of_the_versions_it_wrote() {
    let number = |value: serde_json::Value| -> Actions {
        AddDoc {
            collection: "Number".into(),
            doc_map: Some(value),
            common: Common {
                capture: captures([("number", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into()
    };
    let mut actions = vec![
        node("db0"),
        users("db0", "type User { name: String }"),
        users("db0", "type Number { value: Int }"),
        failing_view_build::add_lens_on("value", on("db0")),
        user("db0", "John"),
    ];
    actions.extend(user_view());
    actions.extend([
        AddView {
            query: "Number { value }".into(),
            // A name whose definition sorts after `UserView`'s: a refresh
            // builds its views in that order.
            sdl: "type Failing { value: Int }".into(),
            transform_cid: failing_view_build::transform(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        HoldViewPushes {
            view: "UserView".into(),
            common: on("db0"),
        }
        .into(),
        user("db0", "Fred"),
        number(json!({})),
        RefreshViews {
            expected_error: Some(failing_view_build::BUILD_ERROR.into()),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        served("db0", &["John"]),
        ExpectHeldViewPushes {
            release: true,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        UpdateDoc {
            collection: "Number".into(),
            doc_id: Text::reference("number"),
            doc_map: json!({"value": 7}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend(refresh());
    actions.extend([
        served("db0", &["Fred", "John"]),
        ExpectHeldViewPushes {
            pushes: 1,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// db0's view `name` over `query`, its collection ID captured as `capture`.
fn view_as(name: &str, query: &str, sdl: &str, capture: &str) -> [Actions; 2] {
    [
        AddView {
            query: query.into(),
            sdl: sdl.into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        GetCollections {
            collection_name: Some(name.into()),
            filtered: true,
            common: Common {
                capture: captures([(capture, "/collections/0/CollectionID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    ]
}

/// A replicator set with no collections takes every collection of db0,
/// `ShelfView` included, which is not Single scope and so does not sync yet:
/// the add succeeds, db0 logs the view's refusal text as it keeps it, the
/// replicator lists both views, and after a refresh db1, which holds neither
/// view, has refused a push of `UserView` and none of `ShelfView`, which the
/// send check held back.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.every_collection")]
#[mantra_macros::req_test("defra.view.sync.push.replicator")]
fn a_replicator_for_every_collection_keeps_a_view_that_does_not_sync_and_sends_none_of_it() {
    let grouping = ViewGrouping::RootDocument;
    let refusal = ViewSyncRefusal::Scope { grouping };
    let mut actions = vec![
        node("db0"),
        node("db1"),
        users(
            "db0",
            "type User { name: String books: [Book] } \
             type Book { title: String author: User }",
        ),
        user("db0", "John"),
    ];
    actions.extend(view_as(
        "UserView",
        "User { name }",
        "type UserView @storage(mode: Materialized) { name: String }",
        "view",
    ));
    actions.extend(view_as(
        "ShelfView",
        "User { name books { title } }",
        "type ShelfView @storage(mode: Materialized) { name: String books: [ShelfBook] } interface ShelfBook { title: String }",
        "shelf",
    ));
    actions.extend([
        built(),
        connect("db0", "db1"),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExpectLog {
            level: "warn".into(),
            contains: format!(
                "{}; a replicator for every collection keeps it, and pushes it once it syncs",
                refusal.text("ShelfView")
            )
            .into(),
            common: on("db0"),
        }
        .into(),
        ListReplicators {
            full: true,
            expected_data: json!([m::object(json!({
                "CollectionIDs": m::contains(json!([m::r("view"), m::r("shelf")])),
            }))]),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        user("db0", "Fred"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db1", ViewPushRefusal::ViewDefinitionNotServed, 1),
        ExpectViewPushRefused {
            view: "ShelfView".into(),
            receiver: "db1".into(),
            reason: ViewPushRefusal::ViewDefinitionNotServed,
            count: 0,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// db0 and db1 each maintain `UserView` over a `User` holding John, then
/// each adds Fred, so both wrote Fred's version independently: db1 holds
/// it as a head when db0 pushes it. db1 still refuses the push with
/// `ViewMaintainedHere`, which comes before the acknowledgement of a held
/// head.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.refusal")]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn a_maintaining_node_refuses_a_push_of_a_version_it_already_holds() {
    let mut actions = vec![
        node("db0"),
        node("db1"),
        users("db0", "type User { name: String }"),
        user("db0", "John"),
    ];
    actions.extend(user_view());
    actions.extend([
        users("db1", "type User { name: String }"),
        user("db1", "John"),
        connect("db0", "db1"),
        receive("db1"),
        user("db1", "Fred"),
        RefreshViews {
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        served("db1", &["Fred", "John"]),
        replicate("db1"),
        user("db0", "Fred"),
    ]);
    actions.extend(refresh());
    actions.extend([
        refused("db1", ViewPushRefusal::ViewMaintainedHere, 1),
        served("db1", &["Fred", "John"]),
    ]);
    run(integration_test::scenario_id!(), actions);
}
