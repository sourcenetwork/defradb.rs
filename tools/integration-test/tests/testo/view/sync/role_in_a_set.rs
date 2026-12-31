//! Collections defined together name each other by their place in their set.
//! A node that no longer holds one of them is a view-only peer for a view
//! that reads it through the other, by selecting it or only by aggregating
//! over it: a refresh starts a switch, never a rebuild from the sources it is
//! left with.

use integration_test::actions::{
    AddCollection, AddView, GetCollections, PatchCollection, RefreshViews, TxnBegin, TxnCommit,
    ViewBuildStatus, ViewGrouping, ViewSyncRefusal, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

/// Adds `Author` and `Book` together and `UserView` as `view` over `query`,
/// deactivates `Book`, and checks that a refresh of the view starts a switch.
fn without_book_the_view_switches(
    id: &'static str,
    view: &str,
    query: &str,
    grouping: ViewGrouping,
) {
    let refusal = ViewSyncRefusal::Scope { grouping };
    TestCase {
        id,
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Author { name: String books: [Book] } \
                      type Book { title: String author: Author }"
                    .into(),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: view.into(),
                query: query.into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("UserView".into()),
                filtered: true,
                common: Common {
                    capture: captures([
                        ("view", "/collections/0/CollectionID"),
                        ("cid", "/collections/0/VersionID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op": "replace", "path": "/Book/IsActive", "value": false}]"#.into(),
                ..Default::default()
            }
            .into(),
            // An autocommit refresh would wait for a peer; a commit does not.
            TxnBegin::default().into(),
            RefreshViews {
                txn: Some(0),
                ..Default::default()
            }
            .into(),
            TxnCommit {
                txn: 0,
                ..Default::default()
            }
            .into(),
            WaitForViewBuild {
                collection_id: Text::reference("view"),
                subject: Some(Text::reference("cid")),
                status: ViewBuildStatus::InProgress,
                // The view's scope is not Single, so it does not sync yet
                // and the switch says so.
                reason: Some(refusal.text("UserView")),
                pending: Some(0),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
fn a_node_without_one_collection_of_a_set_is_view_only_for_a_view_that_reads_it() {
    without_book_the_view_switches(
        integration_test::scenario_id!(),
        "type UserView @storage(mode: Materialized) { name: String books: [BookOf] } interface BookOf { title: String }",
        "Author { name books { title } }",
        ViewGrouping::RootDocument,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_node_without_the_collection_an_aggregate_counts_is_view_only_for_the_view() {
    without_book_the_view_switches(
        integration_test::scenario_id!(),
        "type UserView @storage(mode: Materialized) { name: String bookCount: Int }",
        "Author { name bookCount: COUNT(books: {}) }",
        ViewGrouping::AggregateHost,
    );
}
