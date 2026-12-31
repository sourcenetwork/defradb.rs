//! A view whose output embeds another type, `books: [BookView]`, reaches a
//! view-only peer whole: the peer that only received the view's definition
//! holds the embedded type, embedded only and the field a list, so it serves
//! the view and resolves its types as the producer does. A view that reads its
//! embedded output through a relation does not sync yet: the peer resolves its
//! types all the same, and serves nothing of it.

use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddView, ConnectPeers, NewNode, ReceiveView, Request,
    ViewBuildStatus, ViewGrouping, ViewSyncRefusal, WaitForViewBuild,
};
use integration_test::scenario::{captures, m, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// How long the view-only peer may take to pull the producer's output.
const SWITCH_MILLIS: u64 = 30_000;

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn new_node(node: &str) -> NewNode {
    NewNode {
        network: true,
        common: on(node),
        ..Default::default()
    }
}

/// A field as introspection reports it: its type's kind and what it wraps.
fn field(name: &str, kind: &str, of_type: Option<(&str, &str)>) -> serde_json::Value {
    let of_type = of_type.map(|(name, kind)| json!({"name": name, "kind": kind}));
    json!({"name": name, "type": {"kind": kind, "ofType": of_type}})
}

/// `UserView`'s fields as introspection reports them on the node that added
/// the view, `books` a list of `BookView`.
fn books_field(node: &str) -> Request {
    Request {
        request: r#"query {
            __type(name: "UserView") {
                fields(includeDeprecated: false) { name type { kind ofType { name kind } } }
            }
        }"#
        .into(),
        expected_data: json!({
            "__type": {
                "fields": [
                    field("AVG", "NON_NULL", Some(("Float", "SCALAR"))),
                    field("COUNT", "NON_NULL", Some(("Int", "SCALAR"))),
                    field("GROUP", "LIST", Some(("UserView", "OBJECT"))),
                    field("MAX", "SCALAR", None),
                    field("MIN", "SCALAR", None),
                    field("SIMILARITY", "SCALAR", None),
                    field("SUM", "NON_NULL", Some(("Float", "SCALAR"))),
                    field("books", "LIST", Some(("BookView", "OBJECT"))),
                    field("name", "SCALAR", None),
                ]
            }
        }),
        common: on(node),
        ..Default::default()
    }
}

/// `BookView` resolves as a type of its own, with its `title`, and is no root
/// query.
fn book_view_is_embedded(node: &str) -> [Request; 2] {
    [
        Request {
            request: r#"query {
                __type(name: "BookView") { name kind fields { name type { name kind } } }
            }"#
            .into(),
            expected_data: json!({"__type": {
                "name": "BookView",
                "kind": "OBJECT",
                "fields": m::contains(json!([
                    {"name": "title", "type": {"name": "String", "kind": "SCALAR"}},
                ])),
            }}),
            common: on(node),
            ..Default::default()
        },
        Request {
            request: "query { BookView { title } }".into(),
            expected_error: Some("Cannot query field \"BookView\" on type \"Query\"".into()),
            common: on(node),
            ..Default::default()
        },
    ]
}

#[test]
#[mantra_macros::req_test("defra.view.sync.view_only")]
#[mantra_macros::req_test("defra.view.sync.view_only.embedded_types")]
#[mantra_macros::req_test("defra.view.sync.view_only.list_fields")]
fn a_view_only_peer_holds_the_views_embedded_output_types() {
    let [db0_type, db0_root] = book_view_is_embedded("db0");
    let [db1_type, db1_root] = book_view_is_embedded("db1");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            new_node("db0").into(),
            new_node("db1").into(),
            AddCollection {
                sdl: "type Users { name: String }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Users".into(),
                doc_map: Some(json!({"name": "John"})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl:
                    "type UserView @storage(mode: Materialized) { name: String books: [BookView] } \
                      interface BookView { title: String }"
                        .into(),
                query: "Users { name }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            books_field("db0").into(),
            db0_type.into(),
            db0_root.into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ReceiveView {
                from: "db0".into(),
                view: "UserView".into(),
                common: Common {
                    capture: captures([("cid", "/versionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { UserView { name } }".into(),
                expected_data: json!({"UserView": [{"name": "John"}]}),
                common: Common {
                    eventually: Some(Eventually {
                        timeout_millis: Some(SWITCH_MILLIS),
                        ..Default::default()
                    }),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            books_field("db1").into(),
            db1_type.into(),
            db1_root.into(),
            Request {
                request: "query { UserView { name books { title } } }".into(),
                expected_data: json!({"UserView": [m::object(json!({"name": "John"}))]}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// A view type's fields as introspection reports them: the generated
/// aggregates, `GROUP` a list of the type itself, then `extra` and `name`.
fn view_fields(node: &str, view: &str, extra: Vec<serde_json::Value>) -> Request {
    let mut fields = vec![
        field("AVG", "NON_NULL", Some(("Float", "SCALAR"))),
        field("COUNT", "NON_NULL", Some(("Int", "SCALAR"))),
        field("GROUP", "LIST", Some((view, "OBJECT"))),
        field("MAX", "SCALAR", None),
        field("MIN", "SCALAR", None),
        field("SIMILARITY", "SCALAR", None),
        field("SUM", "NON_NULL", Some(("Float", "SCALAR"))),
    ];
    fields.extend(extra);
    fields.push(field("name", "SCALAR", None));
    Request {
        request: format!(
            r#"query {{
                __type(name: "{view}") {{
                    fields(includeDeprecated: false) {{ name type {{ kind ofType {{ name kind }} }} }}
                }}
            }}"#
        )
        .into(),
        expected_data: json!({"__type": {"fields": fields}}),
        common: on(node),
        ..Default::default()
    }
}

/// `AuthorView`'s and `BookView`'s fields, `books` a list of `BookView`.
fn author_view_types(node: &str) -> [Request; 2] {
    [
        view_fields(
            node,
            "AuthorView",
            vec![field("books", "LIST", Some(("BookView", "OBJECT")))],
        ),
        view_fields(node, "BookView", vec![]),
    ]
}

/// `AuthorView` is grouped by its root document, so it does not sync: db1's
/// switch to it stays unfinished, listed with why, and its queries return nothing, while its
/// types resolve as on db0.
#[test]
#[mantra_macros::req_test("defra.view.sync.view_only")]
#[mantra_macros::req_test("defra.view.sync.view_only.role")]
#[mantra_macros::req_test("defra.view.sync.view_only.embedded_types")]
#[mantra_macros::req_test("defra.view.sync.view_only.list_fields")]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.sync.view_only.switch_status")]
fn a_view_only_peer_resolves_a_view_embedding_a_related_collection_it_lacks() {
    let refusal = ViewSyncRefusal::Scope {
        grouping: ViewGrouping::RootDocument,
    };
    let [db0_author, db0_book] = author_view_types("db0");
    let [db1_author, db1_book] = author_view_types("db1");
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: vec![
            new_node("db0").into(),
            new_node("db1").into(),
            AddCollection {
                sdl: "type Author { name: String books: [Book] } \
                      type Book { name: String author: Author }"
                    .into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({"name": "John"})),
                common: Common {
                    capture: captures([("john", "/docID")]),
                    ..on("db0")
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Book".into(),
                doc_map: Some(json!({"name": "Gents", "_authorID": m::r("john")})),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            AddView {
                sdl: "type AuthorView @storage(mode: Materialized) { name: String books: [BookView] } \
                      interface BookView { name: String }"
                    .into(),
                query: "Author { name books { name } }".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            db0_author.into(),
            db0_book.into(),
            ConnectPeers {
                target: "db1".into(),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
            ReceiveView {
                from: "db0".into(),
                view: "AuthorView".into(),
                common: Common {
                    capture: captures([("cid", "/versionID")]),
                    ..on("db1")
                },
                ..Default::default()
            }
            .into(),
            db1_author.into(),
            db1_book.into(),
            // A first version's collection ID is its version ID.
            WaitForViewBuild {
                collection_id: Text::reference("cid"),
                subject: Some(Text::reference("cid")),
                status: ViewBuildStatus::InProgress,
                reason: Some(refusal.text("AuthorView")),
                pending: Some(0),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { AuthorView { name books { name } } }".into(),
                expected_data: json!({"AuthorView": []}),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
            Request {
                request: "query { Author { name } }".into(),
                expected_error: Some("Cannot query field \"Author\" on type \"Query\"".into()),
                common: on("db1"),
                ..Default::default()
            }
            .into(),
        ],
        ..Default::default()
    }
    .execute();
}

/// Two networked nodes: db0 holds `Users` with John in it and `UserView`,
/// whose output embeds `BookView { title }`. db1 first runs `first`, then
/// receives the view.
fn user_view_received(first: Vec<Actions>) -> Vec<Actions> {
    let mut actions = vec![new_node("db0").into(), new_node("db1").into()];
    actions.extend(first);
    actions.extend([
        AddCollection {
            sdl: "type Users { name: String }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Users".into(),
            doc_map: Some(json!({"name": "John"})),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        AddView {
            sdl: "type UserView @storage(mode: Materialized) { name: String books: [BookView] } \
                  interface BookView { title: String }"
                .into(),
            query: "Users { name }".into(),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        ConnectPeers {
            target: "db1".into(),
            common: on("db0"),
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
        Request {
            request: "query { UserView { name } }".into(),
            expected_data: json!({"UserView": [{"name": "John"}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(SWITCH_MILLIS),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    actions
}

/// db1 has a `BookView` collection of its own, so the one `UserView` embeds
/// does not get the name. `UserView` loses its `books` field in db1's schema,
/// and introspection and variables answer for every collection.
#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.embedded_types.unlisted")]
fn a_view_whose_embedded_types_name_is_taken_leaves_the_schema_whole() {
    let mut actions = user_view_received(vec![
        AddCollection {
            sdl: "type BookView { name: String }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "BookView".into(),
            doc_map: Some(json!({"name": "Emma"})),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    actions.extend([
        view_fields("db1", "UserView", vec![]).into(),
        Request {
            request:
                r#"query { __type(name: "BookViewMutationInputArg") { inputFields { name } } }"#
                    .into(),
            expected_data: json!({"__type": {"inputFields": [{"name": "name"}]}}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query($name: String) { BookView(filter: {name: {_eq: $name}}) { name } }"
                .into(),
            variables: Some(json!({"name": "Emma"})),
            expected_data: json!({"BookView": [{"name": "Emma"}]}),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: actions.into_iter().map(ActionInstance::Sync).collect(),
        ..Default::default()
    }
    .execute();
}

/// db1 holds none of `UserView`'s sources, and its `BookView` is not active.
/// A stored view it adds over `UserView`'s `books` is built from the rows db1
/// serves, not waited for from a peer.
#[test]
#[mantra_macros::req_test("defra.view.sync.view_only.role.view_source")]
fn a_stored_view_over_a_received_view_builds_from_its_rows() {
    let mut actions = user_view_received(vec![]);
    actions.extend([
        AddView {
            sdl: "type OuterView { name: String books: [OuterBook] } \
                  interface OuterBook { title: String }"
                .into(),
            query: "UserView { name books { title } }".into(),
            common: on("db1"),
            ..Default::default()
        }
        .into(),
        Request {
            request: "query { OuterView { name } }".into(),
            expected_data: json!({"OuterView": [{"name": "John"}]}),
            common: Common {
                eventually: Some(Eventually {
                    timeout_millis: Some(SWITCH_MILLIS),
                    ..Default::default()
                }),
                ..on("db1")
            },
            ..Default::default()
        }
        .into(),
    ]);
    TestCase {
        id: integration_test::scenario_id!(),
        client_types: Some(RUST_CLIENTS),
        without_db: true,
        actions: actions.into_iter().map(ActionInstance::Sync).collect(),
        ..Default::default()
    }
    .execute();
}
