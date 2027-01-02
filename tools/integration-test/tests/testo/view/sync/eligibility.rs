//! Which views sync: a view whose sources are public on this node and whose
//! scope is Single, stored and not truncated. Any other view is refused when
//! it is added to the P2P or a replicator's collections, or named by
//! `SyncDocuments`, with the first cause in the order the requirements give.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDACPolicy, AddDoc, AddLens, AddReplicator, AddView, AddViewToSync,
    DeleteCollection, ExpectHeldViewPushes, ExpectLog, HoldViewPushes, ListP2PCollections,
    ListReplicators, NewNode, OpenViewPull, PatchCollection, ReadViewPull, RefreshViews, Request,
    SyncView, Truncate, ViewGrouping, ViewSyncRefusal,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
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

fn collection(node: &str, sdl: impl Into<Text>) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn view(node: &str, query: &str, sdl: &str) -> Actions {
    AddView {
        query: query.into(),
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn user_view(node: &str) -> Actions {
    view(
        node,
        "User { name }",
        "type UserView @storage(mode: Materialized) { name: String }",
    )
}

/// Commits the user policy on `node` as identity 1, captured as `policy`.
fn policy(node: &str) -> Actions {
    AddDACPolicy {
        policy: USER_ACP_POLICY.into(),
        expected_data: json!({ "policyID": m::nonempty_string() }),
        common: Common {
            identity_seed: Some(1),
            capture: captures([("policy", "/policyID")]),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// `type <name> @policy(<the captured policy>) { <fields> }`.
fn under_policy(name: &str, fields: &str) -> Text {
    Text::concat([
        Text::from(format!(r#"type {name} @policy(id: ""#)),
        Text::reference("policy"),
        Text::from(format!(r#"", resource: "users") {{ {fields} }}"#)),
    ])
}

fn add(node: &str, view: &str, refusal: Option<ViewSyncRefusal>) -> Actions {
    AddViewToSync {
        view: view.into(),
        expected_refusal: refusal,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn add_to_replicator(
    node: &str,
    target: &str,
    view: &str,
    refusal: Option<ViewSyncRefusal>,
) -> Actions {
    AddViewToSync {
        view: view.into(),
        replicator: Some(target.into()),
        expected_refusal: refusal,
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn sync(node: &str, view: &str, refusal: ViewSyncRefusal) -> Actions {
    SyncView {
        view: view.into(),
        expected_refusal: Some(refusal),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn p2p_collections(node: &str, count: usize) -> Actions {
    ListP2PCollections {
        expected_data: json!({ "collections": vec![m::nonempty_string(); count] }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn no_replicators(node: &str) -> Actions {
    ListReplicators {
        expected_data: json!({ "peerIDs": [] }),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn scope(grouping: ViewGrouping) -> Option<ViewSyncRefusal> {
    Some(ViewSyncRefusal::Scope { grouping })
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

/// A view over `User { name }`, with `User` under a policy, is refused for
/// the P2P and a replicator's collections, which it is not added to, and for
/// `SyncDocuments`.
#[test]
#[mantra_macros::req_test("defra.view.sync")]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.policy_refusal")]
#[mantra_macros::req_test("defra.view.sync.eligibility.ineligible")]
fn a_view_over_a_source_under_a_policy_is_refused() {
    let refusal = ViewSyncRefusal::Policy {
        collection: "User".into(),
    };
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            node("db1"),
            policy("db0"),
            collection("db0", under_policy("User", "name: String")),
            user_view("db0"),
            add("db0", "UserView", Some(refusal.clone())),
            p2p_collections("db0", 0),
            add_to_replicator("db0", "db1", "UserView", Some(refusal.clone())),
            no_replicators("db0"),
            sync("db0", "UserView", refusal),
        ],
    );
}

/// The policy refusal names the first source under a policy in name order,
/// not the root, and comes before a scope that does not sync and `OnDemand`
/// storage.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.policy_refusal")]
fn the_policy_refusal_comes_first_and_names_the_first_source_by_name() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            policy("db0"),
            collection(
                "db0",
                Text::concat([
                    under_policy("Author", "name: String books: [Book]"),
                    Text::from(" "),
                    under_policy("Book", "title: String author: Author"),
                ]),
            ),
            view(
                "db0",
                "Book { title author { name } }",
                "type BookView @storage(mode: OnDemand) { title: String author: AuthorOf } \
                 interface AuthorOf { name: String }",
            ),
            add(
                "db0",
                "BookView",
                Some(ViewSyncRefusal::Policy {
                    collection: "Author".into(),
                }),
            ),
        ],
    );
}

/// Two authors and their books, with no policy.
fn authors_and_books() -> Actions {
    collection(
        "db0",
        "type Author { name: String books: [Book] } \
         type Book { title: String tags: [String] author: Author }",
    )
}

fn refused_for_scope(id: &'static str, query: &str, sdl: &str, grouping: ViewGrouping) {
    run(
        id,
        vec![
            node("db0"),
            node("db1"),
            authors_and_books(),
            view("db0", query, sdl),
            add("db0", view_name(sdl), scope(grouping)),
            add_to_replicator("db0", "db1", view_name(sdl), scope(grouping)),
            p2p_collections("db0", 0),
            sync("db0", view_name(sdl), ViewSyncRefusal::Scope { grouping }),
        ],
    );
}

fn view_name(sdl: &str) -> &str {
    sdl.trim_start_matches("type ")
        .split([' ', '@'])
        .next()
        .unwrap_or_default()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_over_relations_is_refused_as_grouped_by_its_root_document() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Author { name books { title } }",
        "type UserView @storage(mode: Materialized) { name: String books: [BookOf] } interface BookOf { title: String }",
        ViewGrouping::RootDocument,
    );
}

/// A relation's ID is read from the related document on the side that does not
/// store the link, and the query does not say which side it is on, so both
/// sides are refused.
#[test]
#[mantra_macros::req_test("defra.view.grouping.query_scope")]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_of_a_relations_id_is_refused_as_grouped_by_its_root_document() {
    let refusal = scope(ViewGrouping::RootDocument);
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection(
                "db0",
                "type Publisher { name: String book: Book @primary } \
                 type Book { title: String publisher: Publisher }",
            ),
            view(
                "db0",
                "Book { title publisherID: _publisherID }",
                "type BookView @storage(mode: Materialized) { title: String publisherID: String }",
            ),
            add("db0", "BookView", refusal.clone()),
            view(
                "db0",
                "Publisher { name bookID: _bookID }",
                "type PublisherView @storage(mode: Materialized) { name: String bookID: String }",
            ),
            add("db0", "PublisherView", refusal),
            p2p_collections("db0", 0),
        ],
    );
}

/// The side that does not store the link reads its ID from the related
/// collection, so that collection's policy refuses the view.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.policy_refusal")]
fn a_view_of_an_id_a_collection_under_a_policy_stores_is_refused_for_the_policy() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            policy("db0"),
            collection(
                "db0",
                Text::concat([
                    under_policy("Publisher", "name: String book: Book @primary"),
                    Text::from(" type Book { title: String publisher: Publisher }"),
                ]),
            ),
            view(
                "db0",
                "Book { title publisherID: _publisherID }",
                "type BookView @storage(mode: Materialized) { title: String publisherID: String }",
            ),
            add(
                "db0",
                "BookView",
                Some(ViewSyncRefusal::Policy {
                    collection: "Publisher".into(),
                }),
            ),
            p2p_collections("db0", 0),
        ],
    );
}

/// Where the query alone cannot tell a field of the root document from a
/// related document's, it is taken as a related document's.
#[test]
#[mantra_macros::req_test("defra.view.grouping.query_scope")]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_json_path_filter_and_an_inline_array_aggregate_are_refused() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection(
                "db0",
                "type Log { address: String data: JSON topics: [String] }",
            ),
            view(
                "db0",
                r#"Log(filter: {data: {topic: {_eq: "x"}}}) { address }"#,
                "type TopicView @storage(mode: Materialized) { address: String }",
            ),
            add("db0", "TopicView", scope(ViewGrouping::RootDocument)),
            view(
                "db0",
                "Log { address topicCount: COUNT(topics: {}) }",
                "type TopicCountView @storage(mode: Materialized) { address: String topicCount: Int }",
            ),
            add("db0", "TopicCountView", scope(ViewGrouping::AggregateHost)),
            p2p_collections("db0", 0),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_with_one_aggregate_host_is_refused() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Author { name bookCount: COUNT(books: {}) }",
        "type CountView @storage(mode: Materialized) { name: String bookCount: Int }",
        ViewGrouping::AggregateHost,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_view_with_aggregates_on_two_selections_is_refused() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Author { name bookCount: COUNT(books: {}) books { title tagCount: COUNT(tags: {}) } }",
        "type CountsView @storage(mode: Materialized) { name: String bookCount: Int books: [CountedBook] } \
         interface CountedBook { title: String tagCount: Int }",
        ViewGrouping::AggregateHosts,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_group_by_view_is_refused_as_grouped_by_its_values() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Book(groupBy: [title]) { title }",
        "type TitleView @storage(mode: Materialized) { title: String }",
        ViewGrouping::GroupBy,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.stored_query")]
fn an_ordered_view_is_refused_as_all_scope() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Author(order: {name: ASC}) { name }",
        "type SortedView @storage(mode: Materialized) { name: String }",
        ViewGrouping::All,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_over_the_whole_collection_is_refused_as_all_scope() {
    refused_for_scope(
        integration_test::scenario_id!(),
        "Author(limit: 1) { name }",
        "type FirstView @storage(mode: Materialized) { name: String }",
        ViewGrouping::All,
    );
}

/// Shinzo's event view follows a relation to its transaction, so its outputs
/// are grouped by their root document (#4692).
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn shinzos_log_view_is_refused_as_grouped_by_its_root_document() {
    let refusal = scope(ViewGrouping::RootDocument);
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection(
                "db0",
                "type Transaction { hash: String from: String to: String logs: [Log] } \
                 type Log { address: String topics: [String] data: String \
                 transactionHash: String blockNumber: Int transaction: Transaction }",
            ),
            view(
                "db0",
                "Log { address topics data transactionHash blockNumber transaction { hash from to } }",
                "type LogView @storage(mode: Materialized) { address: String topics: [String] data: String \
                 transactionHash: String blockNumber: Int transaction: LogTransaction } \
                 interface LogTransaction { hash: String from: String to: String }",
            ),
            add("db0", "LogView", refusal),
            p2p_collections("db0", 0),
        ],
    );
}

/// Commits a lens of the `tools/lenses` module `name`, captured as `lens0`.
fn lens(name: &str) -> Actions {
    lens_as(name, "lens0")
}

/// Commits a lens of the `tools/lenses` module `name`, captured as `capture`.
fn lens_as(name: &str, capture: &str) -> Actions {
    AddLens {
        lens: Lens {
            lenses: Some(vec![LensModule {
                path: format!("bin/lenses/{name}.wasm"),
                arguments: serde_json::Value::Null,
            }]),
        },
        common: Common {
            capture: captures([(capture, "/lensID")]),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

fn lensed_user_view() -> Actions {
    AddView {
        query: "User { name }".into(),
        sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
        transform_cid: Some(Text::reference("lens0")),
        common: on("db0"),
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_over_an_fn_lens_is_refused_as_grouped_by_its_group_export() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection("db0", "type User { name: String }"),
            lens("scope_fn"),
            lensed_user_view(),
            add("db0", "UserView", scope(ViewGrouping::LensGroup)),
            p2p_collections("db0", 0),
        ],
    );
}

/// A Single view over `User { name }` through a Single lens is added to the
/// P2P collections.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_single_view_over_a_single_lens_is_added() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection("db0", "type User { name: String }"),
            lens("scope_single"),
            lensed_user_view(),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
        ],
    );
}

/// A view not stored `Materialized` is refused for sync and for
/// `SyncDocuments`, and added once it is patched to `Materialized`.
fn never_synced(id: &'static str, directive: &str, storage: &str) {
    let refusal = || ViewSyncRefusal::NotMaterialized {
        storage: storage.into(),
    };
    run(
        id,
        vec![
            node("db0"),
            node("db1"),
            collection("db0", "type User { name: String }"),
            view(
                "db0",
                "User { name }",
                &format!("type UserView{directive} {{ name: String }}"),
            ),
            add("db0", "UserView", Some(refusal())),
            add_to_replicator("db0", "db1", "UserView", Some(refusal())),
            p2p_collections("db0", 0),
            sync("db0", "UserView", refusal()),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/UserView/ViewStorage", "value": "Materialized"}]"#
                    .into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.on_demand")]
fn an_on_demand_view_is_never_synced() {
    never_synced(
        integration_test::scenario_id!(),
        " @storage(mode: OnDemand)",
        "OnDemand",
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.on_demand")]
fn a_view_added_without_a_directive_is_never_synced() {
    never_synced(integration_test::scenario_id!(), "", "Dagless");
}

/// A truncated view stays in the P2P collections, and a `SyncDocuments` of
/// it fails with the truncate's reason.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.truncated")]
fn a_truncated_view_does_not_sync() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection("db0", "type User { name: String }"),
            user_view("db0"),
            Truncate {
                collection: "UserView".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
            sync("db0", "UserView", ViewSyncRefusal::Truncated),
        ],
    );
}

/// Each node decides from its own definitions: the view is refused where its
/// source has a policy and added where it has none.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.own_definitions")]
fn each_node_decides_from_its_own_definitions() {
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            node("db1"),
            collection("db0", "type User { name: String }"),
            user_view("db0"),
            policy("db1"),
            collection("db1", under_policy("User", "name: String")),
            user_view("db1"),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
            add(
                "db1",
                "UserView",
                Some(ViewSyncRefusal::Policy {
                    collection: "User".into(),
                }),
            ),
            p2p_collections("db1", 0),
        ],
    );
}

/// Binding a policy to the source of a view in the P2P collections makes the
/// view ineligible from that commit: the node logs the refusal once, a
/// `SyncDocuments` of it fails with it, and the view stays in the P2P
/// collections.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
fn a_view_whose_source_gains_a_policy_stops_syncing_at_that_commit() {
    let refusal = ViewSyncRefusal::Policy {
        collection: "User".into(),
    };
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            policy("db0"),
            collection(
                "db0",
                r#"type User @governed(root: "users-root") { name: String }"#,
            ),
            user_view("db0"),
            add("db0", "UserView", None),
            PatchCollection {
                patch: Text::concat([
                    Text::from(r#"[{"op":"add","path":"/User/Policy","value":{"ID":""#),
                    Text::reference("policy"),
                    Text::from(r#"","ResourceName":"users"}}]"#),
                ]),
                common: Common {
                    identity_seed: Some(1),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            ExpectLog {
                level: "warn".into(),
                contains: refusal.text("UserView").into(),
                common: on("db0"),
            }
            .into(),
            sync("db0", "UserView", refusal),
            p2p_collections("db0", 1),
        ],
    );
}

/// db0 with `UserView` over a collection a policy can be bound to.
fn unbound_view(names: &[&str]) -> Vec<Actions> {
    let mut actions = vec![
        node("db0"),
        policy("db0"),
        collection(
            "db0",
            r#"type User @governed(root: "users-root") { name: String }"#,
        ),
    ];
    for name in names {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": name})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
    }
    actions
}

/// Binds the policy to `User`.
fn bind_policy() -> Actions {
    PatchCollection {
        patch: Text::concat([
            Text::from(r#"[{"op":"add","path":"/User/Policy","value":{"ID":""#),
            Text::reference("policy"),
            Text::from(r#"","ResourceName":"users"}}]"#),
        ]),
        common: Common {
            identity_seed: Some(1),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

fn run_in_process(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess]),
        without_db: true,
        actions: actions.into_iter().map(Into::into).collect(),
        ..Default::default()
    }
    .execute();
}

/// A pull that was open when the view stopped being eligible gets nothing
/// more of it.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
fn an_open_pull_of_a_view_whose_source_gains_a_policy_gets_nothing_more() {
    let read = |items| -> Actions {
        ReadViewPull {
            view: "UserView".into(),
            items,
            common: on("db0"),
        }
        .into()
    };
    let mut actions = unbound_view(&["John"]);
    actions.extend([
        user_view("db0"),
        OpenViewPull {
            view: "UserView".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        read(1),
        bind_policy(),
        read(0),
    ]);
    run_in_process(integration_test::scenario_id!(), actions);
}

/// A view moved off a source under a policy goes on serving the output it
/// computed from that source until the new definition's build completes, and
/// here that build fails. None of that output is sent meanwhile, though the
/// active definition reads no source under a policy.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.served_source_under_policy")]
fn output_of_a_source_under_a_policy_is_not_sent_once_the_view_reads_another() {
    // One level deeper than a stored output may nest, so the build fails.
    let too_deep = (0..126).fold(json!(1), |inner, _| json!([inner]));
    run_in_process(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            policy("db0"),
            collection("db0", under_policy("Secret", "meta: JSON")),
            collection("db0", "type Open { meta: JSON }"),
            AddDoc {
                collection: "Secret".into(),
                doc_map: Some(json!({"meta": "John"})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "mutation($meta: JSON) { add_Open(input: {meta: $meta}) { meta } }".into(),
                variables: Some(json!({ "meta": too_deep })),
                expected_data: json!({ "add_Open": [{ "meta": too_deep }] }),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            view(
                "db0",
                "Secret { meta }",
                "type UserView @storage(mode: Materialized) { meta: JSON }",
            ),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/UserView/Query/Query",
                    "value": {"Name": "Open", "Fields": [{"Name": "meta"}]}}]"#
                    .into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            // The failed build leaves the earlier definition's output served.
            Request {
                request: "query { UserView { meta } }".into(),
                expected_data: json!({"UserView": [{"meta": "John"}]}),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            OpenViewPull {
                view: "UserView".into(),
                refused: true,
                common: on("db0"),
            }
            .into(),
        ],
    );
}

/// Of the versions one page wrote, those not yet pushed when the view stops
/// being eligible are not pushed.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
fn a_page_being_pushed_when_its_source_gains_a_policy_is_not_pushed_further() {
    let mut actions = unbound_view(&[]);
    actions.extend([
        user_view("db0"),
        HoldViewPushes {
            view: "UserView".into(),
            common: on("db0"),
        }
        .into(),
    ]);
    for name in ["John", "Fred", "Ada"] {
        actions.push(
            AddDoc {
                collection: "User".into(),
                doc_map: Some(json!({"name": name})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        RefreshViews {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ExpectHeldViewPushes {
            pushes: 1,
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        bind_policy(),
        ExpectHeldViewPushes {
            pushes: 1,
            release: true,
            common: on("db0"),
        }
        .into(),
    ]);
    run_in_process(integration_test::scenario_id!(), actions);
}

/// Activating a definition of a synced view whose scope is not Single makes
/// the view ineligible from that commit: patching its Single lens for an All
/// lens logs the scope refusal once, a `SyncDocuments` of it fails with it,
/// and the view stays in the P2P collections.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
fn a_view_whose_new_definition_is_not_single_stops_syncing_at_that_commit() {
    let refusal = ViewSyncRefusal::Scope {
        grouping: ViewGrouping::All,
    };
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            collection("db0", "type User { name: String }"),
            lens("scope_single"),
            lens_as("scope_all", "lens1"),
            lensed_user_view(),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
            PatchCollection {
                patch: Text::concat([
                    Text::from(r#"[{"op":"replace","path":"/UserView/Query/Transform","value":""#),
                    Text::reference("lens1"),
                    Text::from(r#""}]"#),
                ]),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ExpectLog {
                level: "warn".into(),
                contains: refusal.text("UserView").into(),
                common: on("db0"),
            }
            .into(),
            sync("db0", "UserView", refusal),
            p2p_collections("db0", 1),
        ],
    );
}

/// `OuterView` reads `UserView`, so it is refused for the P2P and a
/// replicator's collections and for `SyncDocuments`, over a stored and over a
/// live `UserView`. `UserView` itself is taken.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.view_source_refusal")]
fn a_view_over_another_view_is_refused() {
    let refusal = ViewSyncRefusal::ViewSource {
        source: "UserView".into(),
    };
    let live = ViewSyncRefusal::ViewSource {
        source: "LiveView".into(),
    };
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            node("db1"),
            collection("db0", "type User { name: String }"),
            user_view("db0"),
            view(
                "db0",
                "UserView { name }",
                "type OuterView { name: String }",
            ),
            view(
                "db0",
                "User { name }",
                "type LiveView @storage(mode: OnDemand) { name: String }",
            ),
            view("db0", "LiveView { name }", "type OverLive { name: String }"),
            add("db0", "OuterView", Some(refusal.clone())),
            add("db0", "OverLive", Some(live)),
            p2p_collections("db0", 0),
            add_to_replicator("db0", "db1", "OuterView", Some(refusal.clone())),
            no_replicators("db0"),
            sync("db0", "OuterView", refusal),
            add("db0", "UserView", None),
            p2p_collections("db0", 1),
        ],
    );
}

/// `UserView` reads `User`, which keeps no commits, so it is refused for the
/// P2P and a replicator's collections and for `SyncDocuments`.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility")]
#[mantra_macros::req_test("defra.view.sync.eligibility.dagless_source_refusal")]
fn a_view_over_a_dagless_collection_is_refused() {
    let refusal = ViewSyncRefusal::DaglessSource {
        collection: "User".into(),
    };
    run(
        integration_test::scenario_id!(),
        vec![
            node("db0"),
            node("db1"),
            collection("db0", "type User @dagless { name: String }"),
            user_view("db0"),
            add("db0", "UserView", Some(refusal.clone())),
            p2p_collections("db0", 0),
            add_to_replicator("db0", "db1", "UserView", Some(refusal.clone())),
            no_replicators("db0"),
            sync("db0", "UserView", refusal),
        ],
    );
}

/// `UserView`, `Materialized` over `Secret`, which has a policy, serving
/// `John`; then `after`; then a pull of the output, which db0 refuses.
fn secret_output_is_refused_after(id: &'static str, after: Vec<Actions>) {
    let mut actions = vec![
        node("db0"),
        policy("db0"),
        collection("db0", under_policy("Secret", "name: String")),
        AddDoc {
            collection: "Secret".into(),
            doc_map: Some(json!({"name": "John"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        view(
            "db0",
            "Secret { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
        ),
        serves_john(),
    ];
    actions.extend(after);
    actions.extend([
        serves_john(),
        OpenViewPull {
            view: "UserView".into(),
            refused: true,
            common: on("db0"),
        }
        .into(),
    ]);
    run_in_process(id, actions);
}

/// db0's `UserView` comes to return `John`.
fn serves_john() -> Actions {
    Request {
        request: "query { UserView { name } }".into(),
        expected_data: json!({"UserView": [{"name": "John"}]}),
        common: Common {
            eventually: Some(Eventually {
                timeout_millis: Some(30_000),
                ..Default::default()
            }),
            ..on("db0")
        },
        ..Default::default()
    }
    .into()
}

/// The collection under a policy is emptied and deactivated: its name leads nowhere, and
/// the output computed from it is still not sent.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.built_sources")]
fn output_of_a_deactivated_source_under_a_policy_is_not_sent() {
    let owner = Common {
        identity_seed: Some(1),
        ..on("db0")
    };
    secret_output_is_refused_after(
        integration_test::scenario_id!(),
        vec![
            Truncate {
                collection: "Secret".into(),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/Secret/IsActive", "value": false}]"#.into(),
                common: owner,
                ..Default::default()
            }
            .into(),
        ],
    );
}

/// The collection under a policy is deleted, and one of the same name with no
/// policy takes its place: the output was computed from the first.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.built_sources")]
fn output_of_a_source_replaced_by_one_without_a_policy_is_not_sent() {
    let owner = Common {
        identity_seed: Some(1),
        ..on("db0")
    };
    secret_output_is_refused_after(
        integration_test::scenario_id!(),
        vec![
            Truncate {
                collection: "Secret".into(),
                common: owner.clone(),
                ..Default::default()
            }
            .into(),
            DeleteCollection {
                names: vec!["Secret".into()],
                common: owner,
                ..Default::default()
            }
            .into(),
            collection("db0", "type Secret { name: String }"),
        ],
    );
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_views_and_views_of_local_sources_refuse_replication() {
    let mut actions = vec![
        node("db0"),
        node("db1"),
        collection("db0", "type User @local { name: String }"),
        collection("db0", "type Book { title: String }"),
        user_view("db0"),
        view(
            "db0",
            "Book { title }",
            "type Titles @local @storage(mode: Materialized) { title: String }",
        ),
    ];
    actions.push(
        AddDoc {
            collection: "User".into(),
            doc_map: Some(json!({"name":"Private"})),
            common: Common {
                capture: captures([("private", "/docID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
    );
    for (name, local) in [("UserView", "User"), ("Titles", "Titles")] {
        let refusal = ViewSyncRefusal::Local {
            collection: local.into(),
        };
        actions.extend([
            SyncView {
                view: name.into(),
                doc_ids: vec![Text::reference("private")],
                expected_refusal: Some(ViewSyncRefusal::SyncedWhole),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            add("db0", name, Some(refusal.clone())),
            add_to_replicator("db0", "db1", name, Some(refusal.clone())),
            sync("db0", name, refusal),
        ]);
    }
    actions.extend([p2p_collections("db0", 0), no_replicators("db0")]);
    actions.extend([
        collection("db1", "type User @local { name: String }"),
        user_view("db1"),
        collection("db1", "type Book { title: String }"),
        AddReplicator {
            target: "db1".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        RefreshViews {
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { UserView { name } }".into(),
            expected_data: json!({"UserView":[{"name":"Private"}]}),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(json!({"title":"Shared"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { Book { title } }".into(),
            expected_data: json!({"Book":[{"title":"Shared"}]}),
            common: Common {
                eventually: Some(Eventually::default()),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { UserView { name } }".into(),
            expected_data: json!({"UserView":[]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    run(integration_test::scenario_id!(), actions);
}
