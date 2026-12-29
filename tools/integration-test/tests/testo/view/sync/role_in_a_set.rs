//! Collections defined together name each other by their place in their set.
//! A node that no longer holds one of them is a view-only peer for a view
//! that reads it through the other: a refresh starts a switch, never a
//! rebuild from the sources it is left with.

use integration_test::actions::{
    AddCollection, AddView, GetCollections, PatchCollection, RefreshViews, TxnBegin, TxnCommit,
    ViewBuildStatus, WaitForViewBuild,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
fn a_node_without_one_collection_of_a_set_is_view_only_for_a_view_that_reads_it() {
    TestCase {
        id: integration_test::scenario_id!(),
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
                sdl: "type UserView { name: String books: [BookOf] } \
                      interface BookOf { title: String }"
                    .into(),
                query: "Author { name books { title } }".into(),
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
                reason: Some("waiting for a peer that serves definition".into()),
                pending: Some(0),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
