//! A view's definition stores its whole query as Go stores it, and every
//! query of the view runs all of it: its `order`, `limit` and `offset`, and
//! those of its nested lists and aggregate targets, with docID as the last
//! sort key of every list it orders.

use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, GetCollections, NewNode, RefreshViews,
    Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const USERS: &str = "type User { name: String age: Int }";
const AUTHORS_AND_BOOKS: &str = "type Author { name: String books: [Book] } \
    type Book { title: String rating: Int @index author: Author }";

fn on(node: &str) -> Common {
    Common {
        node: Some(node.into()),
        ..Default::default()
    }
}

fn node(name: &str) -> Actions {
    NewNode {
        common: on(name),
        ..Default::default()
    }
    .into()
}

fn collection(node: &str, sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        common: on(node),
        ..Default::default()
    }
    .into()
}

fn doc(node: &str, collection: &str, doc: Value) -> Actions {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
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

fn request(node: &str, request: &str, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        common: on(node),
        ..Default::default()
    }
    .into()
}

/// Reads `request` on `node`, capturing each JSON pointer under its name.
fn capture(node: &str, request: &str, pointers: &[(&'static str, &'static str)]) -> Actions {
    Request {
        request: request.into(),
        common: Common {
            capture: pointers
                .iter()
                .map(|(name, pointer)| (name.to_string(), pointer.to_string()))
                .collect(),
            ..on(node)
        },
        ..Default::default()
    }
    .into()
}

/// The stored query of `view` on the default node matches `query`.
fn stored_query(view: &str, query: Value) -> Actions {
    GetCollections {
        collection_name: Some(view.into()),
        expected_data: json!({
            "collections": [m::object(json!({
                "Query": m::object(json!({ "Query": m::object(query) })),
            }))],
        }),
        ..Default::default()
    }
    .into()
}

fn run_on(id: &'static str, clients: Option<&'static [ClientType]>, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: clients,
        without_db: clients.is_some(),
        actions: actions.into_iter().map(ActionInstance::Sync).collect(),
        ..Default::default()
    }
    .execute();
}

/// `order` and `limit` are stored as Go stores them, and the view sorts and
/// limits its output by them.
#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_view_stores_and_runs_its_order_and_limit() {
    let mut actions = vec![collection("db", USERS)];
    for (name, age) in [("Ann", 40), ("Bob", 20), ("Cid", 30)] {
        actions.push(doc("db", "User", json!({ "name": name, "age": age })));
    }
    actions.extend([
        view(
            "db",
            "User(order: {age: ASC}, limit: 2) { name }",
            "type UserView { name: String }",
        ),
        stored_query(
            "UserView",
            json!({
                "Name": "User",
                "Fields": [{ "Name": "name", "Alias": null }],
                "Limit": 2,
                "Offset": null,
                "OrderBy": { "Conditions": [{ "Fields": ["age"], "Direction": "ASC" }] },
                "GroupBy": null,
            }),
        ),
        request(
            "db",
            "query { UserView { name } }",
            json!({ "UserView": [{ "name": "Bob" }, { "name": "Cid" }] }),
        ),
    ]);
    run_on(integration_test::scenario_id!(), None, actions);
}

/// An aggregate's target is stored with its own clauses, and the view
/// applies them.
#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_view_stores_and_runs_its_aggregate_targets() {
    let actions = vec![
        collection("db", AUTHORS_AND_BOOKS),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Ann" })),
            common: Common {
                capture: captures([("ann", "/docID")]),
                ..on("db")
            },
            ..Default::default()
        }
        .into(),
        doc(
            "db",
            "Book",
            json!({ "title": "p", "rating": 2, "_authorID": m::r("ann") }),
        ),
        doc(
            "db",
            "Book",
            json!({ "title": "q", "rating": 5, "_authorID": m::r("ann") }),
        ),
        view(
            "db",
            "Author { name bookCount: COUNT(books: {filter: {rating: {_gt: 3}}}) }",
            "type AuthorView { name: String bookCount: Int }",
        ),
        stored_query(
            "AuthorView",
            json!({
                "Name": "Author",
                "Fields": [
                    { "Name": "name", "Alias": null },
                    {
                        "Name": "COUNT",
                        "Alias": "bookCount",
                        "Targets": [{
                            "Limit": null,
                            "Offset": null,
                            "OrderBy": null,
                            "Filter": { "Conditions": { "rating": { "_gt": 3 } } },
                            "GroupBy": null,
                            "HostName": "books",
                            "ChildName": "",
                        }],
                    },
                ],
            }),
        ),
        request(
            "db",
            "query { AuthorView { name bookCount } }",
            json!({ "AuthorView": [{ "name": "Ann", "bookCount": 1 }] }),
        ),
    ];
    run_on(integration_test::scenario_id!(), None, actions);
}

/// Two users of age 30, written in opposite orders on two nodes, come after
/// the younger one in ascending docID order on both.
#[test]
#[mantra_macros::req_test("defra.view.order.docid_ties")]
fn tied_sort_values_come_in_docid_order_on_every_node() {
    let mut actions = Vec::new();
    for (node_name, tied) in [("db0", ["Ann", "Bob"]), ("db1", ["Bob", "Ann"])] {
        actions.push(node(node_name));
        actions.push(collection(node_name, USERS));
        for name in tied {
            actions.push(doc(node_name, "User", json!({ "name": name, "age": 30 })));
        }
        actions.push(doc(node_name, "User", json!({ "name": "Cid", "age": 20 })));
        actions.push(view(
            node_name,
            "User(order: {age: ASC}) { name age }",
            "type UserView { name: String age: Int }",
        ));
    }
    actions.push(capture(
        "db0",
        "query { User(filter: {age: {_eq: 30}}, order: {_docID: ASC}) { name } }",
        &[
            ("first", "/data/User/0/name"),
            ("second", "/data/User/1/name"),
        ],
    ));
    let expected = json!({
        "UserView": [
            { "name": "Cid", "age": 20 },
            { "name": m::r("first"), "age": 30 },
            { "name": m::r("second"), "age": 30 },
        ],
    });
    for node_name in ["db0", "db1"] {
        actions.push(request(
            node_name,
            "query { UserView { name age } }",
            expected.clone(),
        ));
    }
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// The books of one author, written in `titles` order on `node_name`: `z`
/// rated 2, then the two tied on 1.
fn author_with_tied_books(node_name: &str, titles: [&str; 2]) -> Vec<Actions> {
    let author = format!("author_{node_name}");
    let mut actions = vec![
        node(node_name),
        collection(node_name, AUTHORS_AND_BOOKS),
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Ann" })),
            common: Common {
                capture: [(author.clone(), "/docID".to_string())]
                    .into_iter()
                    .collect(),
                ..on(node_name)
            },
            ..Default::default()
        }
        .into(),
        doc(
            node_name,
            "Book",
            json!({ "title": "z", "rating": 2, "_authorID": m::r(&author) }),
        ),
    ];
    for title in titles {
        actions.push(doc(
            node_name,
            "Book",
            json!({ "title": title, "rating": 1, "_authorID": m::r(&author) }),
        ));
    }
    actions
}

/// A nested `order` with a `limit` keeps the tied book with the smaller
/// docID, whichever was written first, though `rating` has an index; a
/// nested list with no `order` is in docID order, and its `limit` keeps the
/// first of that order.
#[test]
#[mantra_macros::req_test("defra.view.order.docid_ties")]
#[mantra_macros::req_test("defra.view.order.nested")]
fn nested_lists_are_ordered_by_docid_last() {
    let mut actions = Vec::new();
    for (node_name, titles) in [("db0", ["x", "y"]), ("db1", ["y", "x"])] {
        actions.extend(author_with_tied_books(node_name, titles));
        actions.push(view(
            node_name,
            "Author { name books(order: {rating: ASC}, limit: 1) { title } }",
            "type LowestView { name: String books: [LowestBook] } \
             interface LowestBook { title: String }",
        ));
        actions.push(view(
            node_name,
            "Author { name books { title } }",
            "type ShelfView { name: String books: [ShelfBook] } \
             interface ShelfBook { title: String }",
        ));
        actions.push(view(
            node_name,
            "Author { name books(limit: 1) { title } }",
            "type FirstView { name: String books: [FirstBook] } \
             interface FirstBook { title: String }",
        ));
    }
    actions.push(capture(
        "db0",
        "query { Book(filter: {rating: {_eq: 1}}, order: {_docID: ASC}) { title } }",
        &[("lowest", "/data/Book/0/title")],
    ));
    actions.push(capture(
        "db0",
        "query { Book(order: {_docID: ASC}) { title } }",
        &[
            ("book0", "/data/Book/0/title"),
            ("book1", "/data/Book/1/title"),
            ("book2", "/data/Book/2/title"),
        ],
    ));
    for node_name in ["db0", "db1"] {
        actions.push(request(
            node_name,
            "query { LowestView { name books { title } } }",
            json!({ "LowestView": [{ "name": "Ann", "books": [{ "title": m::r("lowest") }] }] }),
        ));
        actions.push(request(
            node_name,
            "query { ShelfView { name books { title } } }",
            json!({ "ShelfView": [{ "name": "Ann", "books": [
                { "title": m::r("book0") },
                { "title": m::r("book1") },
                { "title": m::r("book2") },
            ] }] }),
        ));
        actions.push(request(
            node_name,
            "query { FirstView { name books { title } } }",
            json!({ "FirstView": [{ "name": "Ann", "books": [{ "title": m::r("book0") }] }] }),
        ));
    }
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// Two nodes that wrote a category's children in opposite orders list them in
/// the same docID order in a view, and its `limit` keeps the same child.
#[test]
#[mantra_macros::req_test("defra.view.order.nested")]
fn a_list_of_the_same_type_is_ordered_by_docid() {
    let mut actions = Vec::new();
    for (node_name, names) in [("db0", ["x", "y", "z"]), ("db1", ["z", "y", "x"])] {
        let parent = format!("parent_{node_name}");
        actions.push(node(node_name));
        actions.push(collection(
            node_name,
            "type Category { name: String parent: Category children: [Category] }",
        ));
        actions.push(
            AddDoc {
                collection: "Category".into(),
                doc_map: Some(json!({ "name": "root" })),
                common: Common {
                    capture: [(parent.clone(), "/docID".to_string())]
                        .into_iter()
                        .collect(),
                    ..on(node_name)
                },
                ..Default::default()
            }
            .into(),
        );
        for name in names {
            actions.push(doc(
                node_name,
                "Category",
                json!({ "name": name, "_parentID": m::r(&parent) }),
            ));
        }
        for (name, clause) in [("TreeView", ""), ("FirstChildView", "(limit: 1)")] {
            actions.push(view(
                node_name,
                &format!(
                    r#"Category(filter: {{name: {{_eq: "root"}}}}) {{ name children{clause} {{ name }} }}"#
                ),
                &format!(
                    "type {name} {{ name: String children: [{name}Child] }} \
                     interface {name}Child {{ name: String }}"
                ),
            ));
        }
    }
    actions.push(capture(
        "db0",
        r#"query { Category(filter: {name: {_neq: "root"}}, order: {_docID: ASC}) { name } }"#,
        &[
            ("child0", "/data/Category/0/name"),
            ("child1", "/data/Category/1/name"),
            ("child2", "/data/Category/2/name"),
        ],
    ));
    for node_name in ["db0", "db1"] {
        actions.push(request(
            node_name,
            "query { TreeView { name children { name } } }",
            json!({ "TreeView": [{ "name": "root", "children": [
                { "name": m::r("child0") },
                { "name": m::r("child1") },
                { "name": m::r("child2") },
            ] }] }),
        ));
        actions.push(request(
            node_name,
            "query { FirstChildView { name children { name } } }",
            json!({ "FirstChildView": [{ "name": "root", "children": [
                { "name": m::r("child0") },
            ] }] }),
        ));
    }
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// A lens that passes on what it reads (it copies `name` onto itself), in
/// the order it reads it, returns
/// the users in the query's order, ties in docID order.
#[test]
#[mantra_macros::req_test("defra.view.order.lens_input")]
fn a_lens_reads_the_query_in_its_order() {
    let mut actions = vec![node("db0"), collection("db0", USERS)];
    for (name, age) in [("Bob", 30), ("Ann", 30), ("Cid", 20)] {
        actions.push(doc("db0", "User", json!({ "name": name, "age": age })));
    }
    actions.extend([
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    path: "bin/lenses/copy.wasm".into(),
                    arguments: json!({ "src": "name", "dst": "name" }),
                }]),
            },
            common: Common {
                capture: captures([("lens0", "/lensID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User(order: {age: ASC}) { name age }".into(),
            sdl: "type UserView { name: String age: Int }".into(),
            transform_cid: Some(Text::reference("lens0")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        capture(
            "db0",
            "query { User(filter: {age: {_eq: 30}}, order: {_docID: ASC}) { name } }",
            &[
                ("first", "/data/User/0/name"),
                ("second", "/data/User/1/name"),
            ],
        ),
        request(
            "db0",
            "query { UserView { name age } }",
            json!({
                "UserView": [
                    { "name": "Cid", "age": 20 },
                    { "name": m::r("first"), "age": 30 },
                    { "name": m::r("second"), "age": 30 },
                ],
            }),
        ),
    ]);
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// The debug explain of `UserView`, whose source plan is `source`.
fn explained(source: Value) -> Actions {
    request(
        "db0",
        "query @explain(type: debug) { UserView { name } }",
        json!(m::explain_pattern(json!({
            "explain": { "operationNode": [{
                "selectTopNode": { "selectNode": { "viewNode": source } },
            }] },
        }))),
    )
}

const WRITTEN: [&str; 5] = ["Eve", "Ann", "Dee", "Bob", "Cid"];
const ON_DEMAND_VIEW: &str = "type UserView @storage(mode: OnDemand) { name: String }";

/// `db0` holding the `WRITTEN` users, created in that order.
fn written_users() -> Vec<Actions> {
    let mut actions = vec![node("db0"), collection("db0", USERS)];
    actions.extend(WRITTEN.map(|name| doc("db0", "User", json!({ "name": name }))));
    actions
}

/// `UserView` returns the users in the order they were written.
fn in_written_order() -> Actions {
    request(
        "db0",
        "query { UserView { name } }",
        json!({ "UserView": WRITTEN.map(|name| json!({ "name": name })) }),
    )
}

/// A direct query of an `OnDemand` Single view reads the documents in the
/// order the node does, with no sort.
#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn a_direct_query_of_an_on_demand_single_view_sorts_nothing() {
    let mut actions = written_users();
    actions.extend([
        view("db0", "User { name }", ON_DEMAND_VIEW),
        in_written_order(),
        explained(json!({ "selectTopNode": { "selectNode": { "scanNode": {} } } })),
    ]);
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// Nor is the input of a lens that declares itself Single sorted.
#[test]
#[mantra_macros::req_test("defra.view.order.lens_input")]
fn a_single_lens_of_an_on_demand_view_reads_unsorted_documents() {
    let mut actions = written_users();
    actions.extend([
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    path: "bin/lenses/scope_single.wasm".into(),
                    arguments: Value::Null,
                }]),
            },
            common: Common {
                capture: captures([("lens0", "/lensID")]),
                ..on("db0")
            },
            ..Default::default()
        }
        .into(),
        AddView {
            query: "User { name }".into(),
            sdl: ON_DEMAND_VIEW.into(),
            transform_cid: Some(Text::reference("lens0")),
            common: on("db0"),
            ..Default::default()
        }
        .into(),
        in_written_order(),
        explained(json!({
            "lensNode": { "selectTopNode": { "selectNode": { "scanNode": {} } } },
        })),
    ]);
    run_on(
        integration_test::scenario_id!(),
        Some(RUST_CLIENTS),
        actions,
    );
}

/// `query` as a view of `storage`, over authors written as Eve, Ann, Dee, Bob
/// and Cid, returns one row per author: stored, in the authors' docID order,
/// and `OnDemand`, in the order they were written.
fn rows_per_author(id: &'static str, storage: &str, query: &str, sdl: &str) {
    let mut actions = vec![node("db0"), collection("db0", AUTHORS_AND_BOOKS)];
    actions.extend(WRITTEN.map(|name| doc("db0", "Author", json!({ "name": name }))));
    actions.push(view(
        "db0",
        query,
        &format!("type AuthorView @storage(mode: {storage}) {{ name: String {sdl}"),
    ));
    let expected: [Value; 5] = if storage == "OnDemand" {
        WRITTEN.map(|name| json!({ "name": name }))
    } else {
        actions.push(
            RefreshViews {
                collection_name: Some("AuthorView".into()),
                common: on("db0"),
                ..Default::default()
            }
            .into(),
        );
        actions.push(capture(
            "db0",
            "query { Author(order: {_docID: ASC}) { name } }",
            &[
                ("a0", "/data/Author/0/name"),
                ("a1", "/data/Author/1/name"),
                ("a2", "/data/Author/2/name"),
                ("a3", "/data/Author/3/name"),
                ("a4", "/data/Author/4/name"),
            ],
        ));
        ["a0", "a1", "a2", "a3", "a4"].map(|name| json!({ "name": m::r(name) }))
    };
    actions.push(request(
        "db0",
        "query { AuthorView { name } }",
        json!({ "AuthorView": expected }),
    ));
    run_on(id, Some(RUST_CLIENTS), actions);
}

const WITH_BOOKS: &str = "Author { name books { title } }";
const BOOKS_SDL: &str = "books: [BookOf] } interface BookOf { title: String }";
const WITH_COUNT: &str = "Author { name bookCount: COUNT(books: {}) }";
const COUNT_SDL: &str = "bookCount: Int }";

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn an_on_demand_root_view_reads_in_the_order_written() {
    rows_per_author(
        integration_test::scenario_id!(),
        "OnDemand",
        WITH_BOOKS,
        BOOKS_SDL,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.order.read_order")]
fn an_on_demand_view_counting_books_reads_in_the_order_written() {
    rows_per_author(
        integration_test::scenario_id!(),
        "OnDemand",
        WITH_COUNT,
        COUNT_SDL,
    );
}

/// Its rows are stored and served in the order the build gave them, so the
/// build sorts them.
#[test]
#[mantra_macros::req_test("defra.view.order")]
fn a_stored_root_view_reads_in_docid_order() {
    rows_per_author(
        integration_test::scenario_id!(),
        "Materialized",
        WITH_BOOKS,
        BOOKS_SDL,
    );
}

#[test]
#[mantra_macros::req_test("defra.view.order")]
fn a_stored_view_counting_books_reads_in_docid_order() {
    rows_per_author(
        integration_test::scenario_id!(),
        "Materialized",
        WITH_COUNT,
        COUNT_SDL,
    );
}
