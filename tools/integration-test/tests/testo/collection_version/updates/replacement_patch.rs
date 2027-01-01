use integration_test::actions::shared::ExpectedAction;
use integration_test::actions::{
    AddCollection, AddDoc, AddView, GetCollections, ListActions, PatchCollection,
    ReceiveCollectionVersion, RefreshViews, Request, TxnBegin, TxnDiscard, WaitForBlocks,
};
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::{m, ClientType};
use serde_json::json;
use testo::prelude::IntoAsync;

const USERS: &str = "bafyreiciz2hrrmt7ritk5gf5fyruw46v2tfhq5dc7qto4wgpzluben2smu";
const VIEW: &str = "bafyreiex5xc3do2a42ymbt7tscfx7ifsdmgwkty6dbnfnktyiplqgeap4q";

fn receive(parent: Text, capture: &str) -> ReceiveCollectionVersion {
    ReceiveCollectionVersion {
        parent,
        common: Common {
            capture: captures([(capture, "/versionID")]),
            ..Default::default()
        },
    }
}

fn replacement(name: &str, id: &str, version: &str) -> GetCollections {
    GetCollections {
        txn: Some(0),
        collection_id: Some(id.into()),
        get_inactive: Some(true),
        filtered: true,
        expected_data: json!({"collections": [m::object(json!({
            "Name": name, "CollectionID": id, "VersionID": m::r(version), "IsActive": true,
        }))]}),
        common: Common {
            capture: captures([(&format!("{name}Field"), "/collections/0/Fields/1/FieldID")]),
            ..Default::default()
        },
        ..Default::default()
    }
}

#[test]
#[mantra_macros::req_test(
    "defra.collection_version.patch_replacement",
    "go.collection.refresh_actions"
)]
fn replacing_the_last_versions_keeps_the_collection_and_view_usable() {
    let empty = ListActions {
        expected_data: json!({"actions": []}),
        ..Default::default()
    };
    TestCase {
        id: integration_test::scenario_id!(),
        // Receiving a block without installing it needs the Rust node's blockstore.
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            AddView {
                query: "Users { name }".into(),
                sdl: "type UserView @storage(mode: Materialized) { name: String }".into(),
                ..Default::default()
            }
            .into(),
            receive(USERS.into(), "users").into(),
            receive(VIEW.into(), "view").into(),
            ListActions {
                after_action: Some(ExpectedAction {
                    collection_id: VIEW.into(),
                    action: 2,
                    status: 1,
                }),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                expected_error: Some(format!("collection not found. collection version: {VIEW}")),
                ..Default::default()
            }
            .into_async(),
            ListActions {
                before_release: vec![
                    PatchCollection {
                        patch: Text::concat([
                            r#"[
                                {"op":"copy","from":"/Users","path":"/NewUsers"},
                                {"op":"replace","path":"/NewUsers/VersionID","value":""#
                                .into(),
                            Text::reference("users"),
                            r#""},
                                {"op":"remove","path":"/Users"},
                                {"op":"copy","from":"/UserView","path":"/NewView"},
                                {"op":"replace","path":"/NewView/VersionID","value":""#
                                .into(),
                            Text::reference("view"),
                            r#""},
                                {"op":"remove","path":"/UserView"}
                            ]"#
                            .into(),
                        ]),
                        ..Default::default()
                    }
                    .into(),
                    empty.clone().into(),
                    AddDoc {
                        collection: "Users".into(),
                        doc_map: Some(json!({"name": "Ada"})),
                        ..Default::default()
                    }
                    .into(),
                ],
                ..Default::default()
            }
            .into_async(),
            empty.into(),
            TxnBegin {
                read_only: true,
                ..Default::default()
            }
            .into(),
            replacement("Users", USERS, "users").into(),
            replacement("UserView", VIEW, "view").into(),
            TxnDiscard::default().into(),
            WaitForBlocks {
                cids: vec![
                    USERS.into(),
                    VIEW.into(),
                    Text::reference("users"),
                    Text::reference("view"),
                    Text::reference("UsersField"),
                    Text::reference("UserViewField"),
                ],
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Users { name } UserView { name } }".into(),
                expected_data: json!({"Users": [{"name":"Ada"}], "UserView": []}),
                ..Default::default()
            }
            .into(),
            RefreshViews::default().into(),
            Request {
                request: "query { UserView { name } }".into(),
                expected_data: json!({"UserView": [{"name":"Ada"}]}),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.collection_version.patch_replacement")]
fn replacing_a_relation_target_preserves_the_surviving_relation() {
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(&[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli]),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String books: [Books] } type Books { title: String author: Users }".into(),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                common: Common {
                    capture: captures([
                        ("original", "/collections/0/VersionID"),
                        ("usersID", "/collections/0/CollectionID"),
                    ]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            receive(Text::reference("original"), "next").into(),
            PatchCollection {
                patch: Text::concat([
                    r#"[{"op":"copy","from":"/Users","path":"/NewUsers"},
                        {"op":"replace","path":"/NewUsers/VersionID","value":""#.into(),
                    Text::reference("next"),
                    r#""},{"op":"remove","path":"/Users"}]"#.into(),
                ]),
                ..Default::default()
            }
            .into(),
            GetCollections {
                collection_name: Some("Users".into()),
                filtered: true,
                expected_data: json!({"collections": [m::object(json!({
                    "VersionID": m::r("next"), "CollectionID": m::r("usersID"), "IsActive": true
                }))]}),
                ..Default::default()
            }
            .into(),
            PatchCollection {
                patch: r#"[{"op":"remove","path":"/Users"}]"#.into(),
                expected_error: Some("cannot remove a collection while another field references it".into()),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name":"Ada"})),
                common: Common {
                    capture: captures([("author", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Books".into(),
                doc_map: Some(json!({"title":"Notes", "_authorID":m::r("author")})),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Books { title author { name } } Users { books { title } } }".into(),
                expected_data: json!({
                    "Books": [{"title":"Notes", "author":{"name":"Ada"}}],
                    "Users": [{"books":[{"title":"Notes"}]}]
                }),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}
