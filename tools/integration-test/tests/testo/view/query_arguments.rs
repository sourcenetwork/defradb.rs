use integration_test::actions::shared::{Lens, LensModule};
use integration_test::actions::{
    Actions, AddCollection, AddDoc, AddLens, AddView, RefreshViews, Request,
};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use serde_json::{json, Value};
use testo::action::ActionInstance;

fn add_collection(sdl: &str) -> ActionInstance<Actions> {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn add_view(query: &str, sdl: &str) -> ActionInstance<Actions> {
    AddView {
        query: query.into(),
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

fn add_doc(collection: &str, doc: Value) -> ActionInstance<Actions> {
    AddDoc {
        collection: collection.into(),
        doc_map: Some(doc),
        ..Default::default()
    }
    .into()
}

fn request(query: &str, expected: Value) -> ActionInstance<Actions> {
    Request {
        request: query.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_top_level_arguments_are_stored_and_applied() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type User {
                        name: String
                        age: Int
                    }
                "#,
            ),
            add_view(
                "User(order: {name: ASC}) { name }",
                "type OrderedUsersView @storage(mode: OnDemand) { name: String }",
            ),
            add_view(
                "User(order: {name: ASC}, limit: 2) { name }",
                "type LimitedUsersView @storage(mode: OnDemand) { name: String }",
            ),
            add_view(
                "User(order: {name: ASC}, offset: 2) { name }",
                "type OffsetUsersView @storage(mode: OnDemand) { name: String }",
            ),
            add_view(
                "User(groupBy: [age]) { age }",
                "type GroupedUsersView @storage(mode: OnDemand) { age: Int }",
            ),
            add_view(
                "User(order: {name: ASC}) { name }",
                "type MaterializedOrderedUsersView @storage(mode: Materialized) { name: String }",
            ),
            add_view(
                "User(order: {name: ASC}, limit: 2) { name }",
                "type MaterializedLimitedUsersView @storage(mode: Materialized) { name: String }",
            ),
            add_view(
                "User(order: {name: ASC}, offset: 2) { name }",
                "type MaterializedOffsetUsersView @storage(mode: Materialized) { name: String }",
            ),
            add_view(
                "User(groupBy: [age]) { age }",
                "type MaterializedGroupedUsersView @storage(mode: Materialized) { age: Int }",
            ),
            add_doc("User", json!({ "name": "Cat", "age": 3 })),
            add_doc("User", json!({ "name": "Ann", "age": 1 })),
            add_doc("User", json!({ "name": "Bob", "age": 2 })),
            add_doc("User", json!({ "name": "Dan", "age": 1 })),
            RefreshViews {
                collection_name: Some("MaterializedOrderedUsersView".into()),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("MaterializedLimitedUsersView".into()),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("MaterializedOffsetUsersView".into()),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("MaterializedGroupedUsersView".into()),
                ..Default::default()
            }
            .into(),
            request(
                "query { OrderedUsersView { name } }",
                json!({ "OrderedUsersView": [
                    { "name": "Ann" },
                    { "name": "Bob" },
                    { "name": "Cat" },
                    { "name": "Dan" },
                ] }),
            ),
            request(
                "query { LimitedUsersView { name } }",
                json!({ "LimitedUsersView": [
                    { "name": "Ann" },
                    { "name": "Bob" },
                ] }),
            ),
            request(
                "query { OffsetUsersView { name } }",
                json!({ "OffsetUsersView": [
                    { "name": "Cat" },
                    { "name": "Dan" },
                ] }),
            ),
            request(
                "query { GroupedUsersView { age } }",
                json!({ "GroupedUsersView": m::unordered(json!([
                    { "age": 3 },
                    { "age": 1 },
                    { "age": 2 },
                ])) }),
            ),
            request(
                "query { MaterializedOrderedUsersView { name } }",
                json!({ "MaterializedOrderedUsersView": [
                    { "name": "Ann" },
                    { "name": "Bob" },
                    { "name": "Cat" },
                    { "name": "Dan" },
                ] }),
            ),
            request(
                "query { MaterializedLimitedUsersView { name } }",
                json!({ "MaterializedLimitedUsersView": [
                    { "name": "Ann" },
                    { "name": "Bob" },
                ] }),
            ),
            request(
                "query { MaterializedOffsetUsersView { name } }",
                json!({ "MaterializedOffsetUsersView": [
                    { "name": "Cat" },
                    { "name": "Dan" },
                ] }),
            ),
            request(
                "query { MaterializedGroupedUsersView { age } }",
                json!({ "MaterializedGroupedUsersView": m::unordered(json!([
                    { "age": 3 },
                    { "age": 1 },
                    { "age": 2 },
                ])) }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_nested_relation_arguments_are_stored_and_applied() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type Author {
                        name: String
                        books: [Book]
                    }
                    type Book {
                        title: String
                        rating: Int
                        author: Author
                    }
                "#,
            ),
            add_view(
                r#"Author {
                    name
                    books(filter: {rating: {_eq: 2}}) { title }
                }"#,
                "type FilteredBooksView @storage(mode: OnDemand) { name: String books: [Book] }",
            ),
            add_view(
                r#"Author {
                    name
                    books(filter: {rating: {_eq: 2}}) { title }
                }"#,
                "type FilteredBooksMatView @storage(mode: Materialized) { name: String books: [Book] }",
            ),
            add_view(
                r#"Author {
                    name
                    books(order: {rating: ASC}) { title }
                }"#,
                "type OrderedBooksView @storage(mode: OnDemand) { name: String books: [Book] }",
            ),
            add_view(
                r#"Author {
                    name
                    books(order: {rating: ASC}) { title }
                }"#,
                "type OrderedBooksMatView @storage(mode: Materialized) { name: String books: [Book] }",
            ),
            add_view(
                r#"Author {
                    name
                    books(order: {rating: ASC}, limit: 1) { title }
                }"#,
                "type LimitedBooksView @storage(mode: OnDemand) { name: String books: [Book] }",
            ),
            add_view(
                r#"Author {
                    name
                    books(order: {rating: ASC}, limit: 1) { title }
                }"#,
                "type LimitedBooksMatView @storage(mode: Materialized) { name: String books: [Book] }",
            ),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ann" })),
                common: Common {
                    capture: captures([("ann", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            add_doc(
                "Book",
                json!({ "title": "C", "rating": 3, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "A", "rating": 1, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "B", "rating": 2, "_authorID": m::r("ann") }),
            ),
            RefreshViews {
                collection_name: Some("FilteredBooksMatView".into()),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("OrderedBooksMatView".into()),
                ..Default::default()
            }
            .into(),
            RefreshViews {
                collection_name: Some("LimitedBooksMatView".into()),
                ..Default::default()
            }
            .into(),
            request(
                "query { FilteredBooksView { name books { title } } }",
                json!({ "FilteredBooksView": [{
                    "name": "Ann",
                    "books": [{ "title": "B" }],
                }] }),
            ),
            request(
                "query { FilteredBooksMatView { name books { title } } }",
                json!({ "FilteredBooksMatView": [{
                    "name": "Ann",
                    "books": [{ "title": "B" }],
                }] }),
            ),
            request(
                "query { OrderedBooksView { name books { title } } }",
                json!({ "OrderedBooksView": [{
                    "name": "Ann",
                    "books": [
                        { "title": "A" },
                        { "title": "B" },
                        { "title": "C" },
                    ],
                }] }),
            ),
            request(
                "query { OrderedBooksMatView { name books { title } } }",
                json!({ "OrderedBooksMatView": [{
                    "name": "Ann",
                    "books": [
                        { "title": "A" },
                        { "title": "B" },
                        { "title": "C" },
                    ],
                }] }),
            ),
            request(
                "query { LimitedBooksView { name books { title } } }",
                json!({ "LimitedBooksView": [{
                    "name": "Ann",
                    "books": [{ "title": "A" }],
                }] }),
            ),
            request(
                "query { LimitedBooksMatView { name books { title } } }",
                json!({ "LimitedBooksMatView": [{
                    "name": "Ann",
                    "books": [{ "title": "A" }],
                }] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_aggregate_target_arguments_are_stored_and_applied() {
    let query = r#"Author {
        name
        filtered: COUNT(books: {filter: {rating: {_gt: 1}}})
        limited: COUNT(books: {limit: 1})
        offsetLimited: COUNT(books: {offset: 1})
        distinct: COUNT(books: {groupBy: [rating]})
        topTwo: SUM(books: {field: rating, order: {rating: DESC}, limit: 2})
        bounded: COUNT(books: {filter: {_and: [{rating: {_gt: 1}}, {rating: {_lt: 3}}]}})
        tieBroken: SUM(books: {field: pages, order: [{rating: ASC}, {title: DESC}], limit: 2})
    }"#;
    let sdl = r#"type AggregateBooksView @storage(mode: OnDemand) {
        name: String
        filtered: Int
        limited: Int
        offsetLimited: Int
        distinct: Int
        topTwo: Int
        bounded: Int
        tieBroken: Int
    }"#;
    let materialized_sdl = r#"type AggregateBooksMatView @storage(mode: Materialized) {
        name: String
        filtered: Int
        limited: Int
        offsetLimited: Int
        distinct: Int
        topTwo: Int
        bounded: Int
        tieBroken: Int
    }"#;

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type Author {
                        name: String
                        books: [Book]
                    }
                    type Book {
                        title: String
                        rating: Int
                        pages: Int
                        author: Author
                    }
                "#,
            ),
            add_view(query, sdl),
            add_view(query, materialized_sdl),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ann" })),
                common: Common {
                    capture: captures([("ann", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            add_doc(
                "Book",
                json!({ "title": "C", "rating": 3, "pages": 30, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "A", "rating": 1, "pages": 10, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "B", "rating": 2, "pages": 20, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "D", "rating": 2, "pages": 40, "_authorID": m::r("ann") }),
            ),
            RefreshViews {
                collection_name: Some("AggregateBooksMatView".into()),
                ..Default::default()
            }
            .into(),
            request(
                "query { AggregateBooksView { name filtered limited offsetLimited distinct topTwo bounded tieBroken } }",
                json!({ "AggregateBooksView": [{
                    "name": "Ann",
                    "filtered": 3,
                    "limited": 1,
                    "offsetLimited": 3,
                    "distinct": 3,
                    "topTwo": 5,
                    "bounded": 2,
                    "tieBroken": 50,
                }] }),
            ),
            request(
                "query { AggregateBooksMatView { name filtered limited offsetLimited distinct topTwo bounded tieBroken } }",
                json!({ "AggregateBooksMatView": [{
                    "name": "Ann",
                    "filtered": 3,
                    "limited": 1,
                    "offsetLimited": 3,
                    "distinct": 3,
                    "topTwo": 5,
                    "bounded": 2,
                    "tieBroken": 50,
                }] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_query_order_and_limit_reach_a_lens() {
    let query = "User(order: {name: ASC}, limit: 2) { name }";
    let mut actions = vec![
        add_collection("type User { name: String }"),
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "src": "name", "dst": "fullName" }),
                    path: "bin/lenses/copy.wasm".into(),
                }]),
            },
            common: Common {
                capture: captures([("lens", "/lensID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (name, storage) in [
        ("LensedUsersView", "OnDemand"),
        ("LensedUsersMatView", "Materialized"),
    ] {
        actions.push(
            AddView {
                query: query.into(),
                sdl: format!("type {name} @storage(mode: {storage}) {{ fullName: String }}").into(),
                transform_cid: Some(Text::concat([
                    Text::from(""),
                    Text::reference("lens"),
                    Text::from(""),
                ])),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        add_doc("User", json!({ "name": "Cat" })),
        add_doc("User", json!({ "name": "Ann" })),
        add_doc("User", json!({ "name": "Bob" })),
        add_doc("User", json!({ "name": "Dan" })),
        RefreshViews {
            collection_name: Some("LensedUsersMatView".into()),
            ..Default::default()
        }
        .into(),
        request(
            "query { LensedUsersView { fullName } }",
            json!({ "LensedUsersView": [
                { "fullName": "Ann" },
                { "fullName": "Bob" },
            ] }),
        ),
        request(
            "query { LensedUsersMatView { fullName } }",
            json!({ "LensedUsersMatView": [
                { "fullName": "Ann" },
                { "fullName": "Bob" },
            ] }),
        ),
    ]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_relation_within_relation_keeps_its_nested_fields() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type Publisher {
                        name: String
                        authors: [Author]
                    }
                    type Author {
                        name: String
                        publisher: Publisher
                        books: [Book]
                    }
                    type Book {
                        title: String
                        rating: Int
                        author: Author
                    }
                "#,
            ),
            add_view(
                r#"Publisher {
                    name
                    authors {
                        name
                        books(order: {rating: ASC}) { title }
                    }
                }"#,
                "type PublisherView @storage(mode: OnDemand) { name: String authors: [Author] }",
            ),
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({ "name": "P" })),
                common: Common {
                    capture: captures([("publisher", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({
                    "name": "Ann",
                    "_publisherID": m::r("publisher"),
                })),
                common: Common {
                    capture: captures([("ann", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            add_doc(
                "Book",
                json!({ "title": "C", "rating": 3, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "A", "rating": 1, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "B", "rating": 2, "_authorID": m::r("ann") }),
            ),
            request(
                "query { PublisherView { name authors { name books { title } } } }",
                json!({ "PublisherView": [{
                    "name": "P",
                    "authors": [{
                        "name": "Ann",
                        "books": [
                            { "title": "A" },
                            { "title": "B" },
                            { "title": "C" },
                        ],
                    }],
                }] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_group_window_is_applied_once() {
    let query = r#"User(groupBy: [age]) { age people: GROUP(order: {name: ASC}, limit: 1, offset: 1) { name } }"#;
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection("type User { name: String age: Int }"),
            add_view(
                query,
                "type GroupWindowView @storage(mode: OnDemand) { age: Int people: [User] }",
            ),
            add_doc("User", json!({ "name": "John", "age": 32 })),
            add_doc("User", json!({ "name": "Bob", "age": 32 })),
            request(
                "query { GroupWindowView { age people { name } } }",
                json!({ "GroupWindowView": [{
                    "age": 32,
                    "people": [{ "name": "John" }],
                }] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_relation_limit_applies_through_a_to_one_relation() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type Author {
                        name: String
                        books: [Book]
                    }
                    type Book {
                        title: String
                        rating: Int
                        author: Author
                    }
                "#,
            ),
            add_view(
                r#"Book(filter: {title: {_eq: "A"}}) {
                    title
                    author {
                        name
                        books(order: {rating: ASC}, limit: 1) { title }
                    }
                }"#,
                "type BookAuthorView @storage(mode: OnDemand) { title: String author: Author }",
            ),
            AddDoc {
                collection: "Author".into(),
                doc_map: Some(json!({ "name": "Ann" })),
                common: Common {
                    capture: captures([("ann", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            add_doc(
                "Book",
                json!({ "title": "B", "rating": 2, "_authorID": m::r("ann") }),
            ),
            add_doc(
                "Book",
                json!({ "title": "A", "rating": 1, "_authorID": m::r("ann") }),
            ),
            request(
                "query { BookAuthorView { title author { name books { title } } } }",
                json!({ "BookAuthorView": [{
                    "title": "A",
                    "author": {
                        "name": "Ann",
                        "books": [{ "title": "A" }],
                    },
                }] }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_nested_relation_arguments_reach_a_lens() {
    let query = r#"Author {
        name
        books(filter: {rating: {_gt: 1}}, order: {rating: DESC}, limit: 1) { title }
    }"#;
    let mut actions = vec![
        add_collection(
            r#"
                type Author {
                    name: String
                    books: [Book]
                }
                type Book {
                    title: String
                    rating: Int
                    author: Author
                }
            "#,
        ),
        AddLens {
            lens: Lens {
                lenses: Some(vec![LensModule {
                    arguments: json!({ "src": "name", "dst": "fullName" }),
                    path: "bin/lenses/copy.wasm".into(),
                }]),
            },
            common: Common {
                capture: captures([("lens", "/lensID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
    ];
    for (name, storage) in [
        ("LensedBooksView", "OnDemand"),
        ("LensedBooksMatView", "Materialized"),
    ] {
        actions.push(
            AddView {
                query: query.into(),
                sdl: format!(
                    "type {name} @storage(mode: {storage}) {{ fullName: String books: [Book] }}"
                )
                .into(),
                transform_cid: Some(Text::concat([
                    Text::from(""),
                    Text::reference("lens"),
                    Text::from(""),
                ])),
                ..Default::default()
            }
            .into(),
        );
    }
    actions.extend([
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": "Ann" })),
            common: Common {
                capture: captures([("ann", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        add_doc(
            "Book",
            json!({ "title": "A", "rating": 1, "_authorID": m::r("ann") }),
        ),
        add_doc(
            "Book",
            json!({ "title": "B", "rating": 2, "_authorID": m::r("ann") }),
        ),
        add_doc(
            "Book",
            json!({ "title": "C", "rating": 3, "_authorID": m::r("ann") }),
        ),
        RefreshViews {
            collection_name: Some("LensedBooksMatView".into()),
            ..Default::default()
        }
        .into(),
        request(
            "query { LensedBooksView { fullName books { title } } }",
            json!({ "LensedBooksView": [{
                "fullName": "Ann",
                "books": [{ "title": "C" }],
            }] }),
        ),
        request(
            "query { LensedBooksMatView { fullName books { title } } }",
            json!({ "LensedBooksMatView": [{
                "fullName": "Ann",
                "books": [{ "title": "C" }],
            }] }),
        ),
    ]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        ..Default::default()
    }
    .execute();
}

/// A limited list inside a limited list: each author keeps its own page of
/// books, empty when the offset passes them all, on a live and a stored view.
#[test]
#[mantra_macros::req_test("defra.view.query_arguments")]
fn view_relation_limits_apply_to_a_list_within_a_list() {
    let query = r#"Publisher {
        name
        authors(order: {name: ASC}, limit: 2) {
            name
            books(order: {rating: ASC}, limit: 1, offset: 1) { title }
        }
    }"#;
    let author = |name: &str| -> ActionInstance<Actions> {
        AddDoc {
            collection: "Author".into(),
            doc_map: Some(json!({ "name": name, "_publisherID": m::r("publisher") })),
            common: Common {
                capture: captures([(name, "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into()
    };
    let book = |title: &str, rating: i64, author: &str| {
        add_doc(
            "Book",
            json!({ "title": title, "rating": rating, "_authorID": m::r(author) }),
        )
    };
    let pages = json!([{
        "name": "P",
        "authors": [
            { "name": "Ann", "books": [{ "title": "B" }] },
            { "name": "Bob", "books": [] },
        ],
    }]);

    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            add_collection(
                r#"
                    type Publisher {
                        name: String
                        authors: [Author]
                    }
                    type Author {
                        name: String
                        publisher: Publisher
                        books: [Book]
                    }
                    type Book {
                        title: String
                        rating: Int
                        author: Author
                    }
                "#,
            ),
            add_view(
                query,
                "type PagesView @storage(mode: OnDemand) { name: String authors: [Author] }",
            ),
            add_view(
                query,
                "type PagesMatView @storage(mode: Materialized) { name: String authors: [Author] }",
            ),
            AddDoc {
                collection: "Publisher".into(),
                doc_map: Some(json!({ "name": "P" })),
                common: Common {
                    capture: captures([("publisher", "/docID")]),
                    ..Default::default()
                },
                ..Default::default()
            }
            .into(),
            author("Cat"),
            author("Bob"),
            author("Ann"),
            book("C", 3, "Ann"),
            book("A", 1, "Ann"),
            book("B", 2, "Ann"),
            book("D", 1, "Bob"),
            book("E", 1, "Cat"),
            book("F", 2, "Cat"),
            RefreshViews {
                collection_name: Some("PagesMatView".into()),
                ..Default::default()
            }
            .into(),
            request(
                "query { PagesView { name authors { name books { title } } } }",
                json!({ "PagesView": pages.clone() }),
            ),
            request(
                "query { PagesMatView { name authors { name books { title } } } }",
                json!({ "PagesMatView": pages }),
            ),
        ],
        ..Default::default()
    }
    .execute();
}
