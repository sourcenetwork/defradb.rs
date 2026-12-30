//! A view runs the query its definition stores, every clause of it
//! (`defra.view.stored_query`), with docID as the last sort key of every
//! list it orders (`defra.view.order.docid_ties`, `defra.view.order.nested`).

use std::sync::Arc;

use db::{DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB};
use query::{QueryExecutor, QueryRequest};
use serde_json::{json, Value};
use storage::RegolithStore;

const SDL: &str = "type User { name: String age: Int } \
    type Author { name: String books: [Book] } \
    type Book { title: String rating: Int @index tags: [String] genre: String author: Author }";

struct Node {
    db: Arc<DB>,
    queries: Arc<dyn QueryExecutor>,
}

impl Node {
    async fn new() -> Self {
        Self::with_sdl(SDL).await
    }

    async fn with_sdl(sdl: &str) -> Self {
        let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let registry = Arc::new(DbTransactionRegistry::new(Arc::clone(&db)));
        let queries: Arc<dyn QueryExecutor> =
            Arc::new(query::QueryRunner::with_arc_registry_and_provider(
                LensedAutoCommitFetcher::new(Arc::clone(&db)),
                DbCollectionProvider::new_arc(Arc::clone(&db)),
                registry,
            ));
        Self { db, queries }
    }

    async fn request(&self, request: &str) -> Value {
        let response = self.queries.execute(QueryRequest::new(request)).await;
        assert!(!response.has_errors(), "{request}: {:?}", response.errors);
        response.data.unwrap()
    }

    /// Creates one `collection` document from `input` and returns its docID.
    async fn create(&self, collection: &str, input: &str) -> String {
        let mutation = format!("mutation {{ add_{collection}(input: {input}) {{ _docID }} }}");
        let txn = self.queries.begin_txn(false).await.unwrap();
        let response = self
            .queries
            .execute_in_txn(QueryRequest::new(&mutation), &txn)
            .await;
        assert!(!response.has_errors(), "{mutation}: {:?}", response.errors);
        self.queries.commit_txn(&txn).await.unwrap();
        let created = response.data.unwrap();
        let value = &created[format!("add_{collection}")];
        let doc = if value.is_array() { &value[0] } else { value };
        doc["_docID"].as_str().unwrap().to_string()
    }

    async fn view(&self, query: &str, sdl: &str) {
        DbTransactionRegistry::new(Arc::clone(&self.db))
            .add_view(
                &defra_core::RequestContext::ambient(),
                query,
                sdl,
                None,
                query::QueryLimits::default(),
            )
            .await
            .unwrap();
    }

    async fn rows(&self, view: &str, selection: &str) -> Value {
        self.request(&format!("{{ {view} {{ {selection} }} }}"))
            .await
            .get(view)
            .cloned()
            .unwrap()
    }
}

const STORAGES: [&str; 2] = ["Materialized", "OnDemand"];

/// Two users of age 30 come in ascending docID order after the younger one,
/// whichever was written first, stored or run live.
#[test]
#[mantra_macros::req_test("defra.view.order.docid_ties")]
fn equal_sort_values_come_in_docid_order() {
    workers::block_on(async {
        for storage in STORAGES {
            let mut orders = Vec::new();
            for names in [["Ann", "Bob"], ["Bob", "Ann"]] {
                let node = Node::new().await;
                let mut tied = Vec::new();
                for name in names {
                    let id = node
                        .create("User", &format!(r#"{{name: "{name}", age: 30}}"#))
                        .await;
                    tied.push((id, name));
                }
                node.create("User", r#"{name: "Cid", age: 20}"#).await;
                node.view(
                    "User(order: {age: ASC}) { name age }",
                    &format!("type UserView @storage(mode: {storage}) {{ name: String age: Int }}"),
                )
                .await;
                tied.sort();
                let expected: Vec<Value> = std::iter::once(json!({"name": "Cid", "age": 20}))
                    .chain(
                        tied.iter()
                            .map(|(_, name)| json!({"name": name, "age": 30})),
                    )
                    .collect();
                let rows = node.rows("UserView", "name age").await;
                assert_eq!(rows, Value::Array(expected), "{storage}");
                orders.push(rows);
            }
            assert_eq!(orders[0], orders[1], "{storage}: the same on both nodes");
        }
    })
    .unwrap();
}

/// A nested `order` with a `limit` keeps the tied book with the smaller
/// docID, whichever was written first, though `rating` has an index.
#[test]
#[mantra_macros::req_test("defra.view.order.docid_ties")]
fn a_nested_limit_keeps_the_tie_with_the_smaller_docid() {
    workers::block_on(async {
        for storage in STORAGES {
            for titles in [["x", "y"], ["y", "x"]] {
                let node = Node::new().await;
                let author = node.create("Author", r#"{name: "A"}"#).await;
                node.create(
                    "Book",
                    &format!(r#"{{title: "z", rating: 2, _authorID: "{author}"}}"#),
                )
                .await;
                let mut tied = Vec::new();
                for title in titles {
                    let id = node
                        .create(
                            "Book",
                            &format!(r#"{{title: "{title}", rating: 1, _authorID: "{author}"}}"#),
                        )
                        .await;
                    tied.push((id, title));
                }
                node.view(
                    "Author { name books(order: {rating: ASC}, limit: 1) { title } }",
                    &format!(
                        "type AuthorView @storage(mode: {storage}) {{ name: String books: [BookOf] }} \
                         interface BookOf {{ title: String }}"
                    ),
                )
                .await;
                tied.sort();
                assert_eq!(
                    node.rows("AuthorView", "name books { title }").await,
                    json!([{"name": "A", "books": [{"title": tied[0].1}]}]),
                    "{storage}, written {titles:?}"
                );
            }
        }
    })
    .unwrap();
}

/// Every author keeps its own page of a limited list, with and without an
/// index on the relation, and with a filter another index serves.
#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
#[mantra_macros::req_test("defra.view.order.nested")]
fn a_nested_limit_pages_each_parent_with_and_without_an_index() {
    workers::block_on(async {
        let indexed = SDL.replace("author: Author }", "author: Author @index }");
        assert_ne!(indexed, SDL);
        for sdl in [SDL, indexed.as_str()] {
            for storage in STORAGES {
                let node = Node::with_sdl(sdl).await;
                let mut authors = Vec::new();
                for name in ["A", "B"] {
                    let id = node
                        .create("Author", &format!(r#"{{name: "{name}"}}"#))
                        .await;
                    authors.push((id, name, Vec::new()));
                }
                for rating in 1..=3 {
                    for (author, name, books) in &mut authors {
                        let title = format!("{name}{rating}");
                        let id = node
                            .create(
                                "Book",
                                &format!(
                                    r#"{{title: "{title}", rating: {rating}, _authorID: "{author}"}}"#
                                ),
                            )
                            .await;
                        books.push((id, rating, title));
                    }
                }
                let mut pages = Vec::new();
                for (view, list, lowest) in [
                    ("PageView", "books(limit: 2)", 1),
                    ("FilterView", "books(filter: {rating: {_gt: 1}}, limit: 1)", 2),
                ] {
                    node.view(
                        &format!("Author {{ name {list} {{ title }} }}"),
                        &format!(
                            "type {view} @storage(mode: {storage}) \
                             {{ name: String books: [{view}Book] }} \
                             interface {view}Book {{ title: String }}"
                        ),
                    )
                    .await;
                    pages.push((view, lowest, 3 - lowest as usize));
                }
                for (view, lowest, count) in pages {
                    let rows = node.rows(view, "name books { title }").await;
                    let rows = rows.as_array().unwrap();
                    assert_eq!(rows.len(), 2, "{view} {storage}");
                    for (_, name, books) in &authors {
                        let mut kept: Vec<_> =
                            books.iter().filter(|book| book.1 >= lowest).collect();
                        kept.sort();
                        let titles: Vec<Value> = kept[..count]
                            .iter()
                            .map(|book| json!({ "title": book.2 }))
                            .collect();
                        let expected = json!({ "name": name, "books": titles });
                        assert!(
                            rows.contains(&expected),
                            "{view} {storage}: {rows:?} lacks {expected}"
                        );
                    }
                }
            }
        }
    })
    .unwrap();
}

/// A related list with no `order` lists its children in docID order, and a
/// `limit` keeps the first of them.
#[test]
#[mantra_macros::req_test("defra.view.order.nested")]
fn a_related_list_without_order_is_in_docid_order() {
    workers::block_on(async {
        for storage in STORAGES {
            let node = Node::new().await;
            let author = node.create("Author", r#"{name: "A"}"#).await;
            let mut books = Vec::new();
            for title in ["p", "q", "r", "s"] {
                let id = node
                    .create(
                        "Book",
                        &format!(r#"{{title: "{title}", rating: 1, _authorID: "{author}"}}"#),
                    )
                    .await;
                books.push((id, title));
            }
            books.sort();
            node.view(
                "Author { name books { title } }",
                &format!(
                    "type AuthorView @storage(mode: {storage}) {{ name: String books: [BookOf] }} \
                     interface BookOf {{ title: String }}"
                ),
            )
            .await;
            node.view(
                "Author { name books(limit: 1) { title } }",
                &format!(
                    "type FirstView @storage(mode: {storage}) {{ name: String books: [FirstOf] }} \
                     interface FirstOf {{ title: String }}"
                ),
            )
            .await;
            let all: Vec<Value> = books
                .iter()
                .map(|(_, title)| json!({"title": title}))
                .collect();
            assert_eq!(
                node.rows("AuthorView", "name books { title }").await,
                json!([{"name": "A", "books": all}]),
                "{storage}"
            );
            assert_eq!(
                node.rows("FirstView", "name books { title }").await,
                json!([{"name": "A", "books": [all[0].clone()]}]),
                "{storage}"
            );
        }
    })
    .unwrap();
}

/// A list of the view's own source type, and one of a type defined in a cycle
/// with it, are in docID order too, whatever order the children were written
/// in, and a `limit` keeps the first of them.
#[test]
#[mantra_macros::req_test("defra.view.order.nested")]
fn a_list_of_a_self_reference_is_in_docid_order() {
    const CATEGORY: &str = "type Category { name: String parent: Category children: [Category] }";
    const SHELF: &str = r#"type Shelf {
            name: String
            books: [Book]
            first: Book @primary @relation(name: "first_book")
        }
        type Book {
            name: String
            shelf: Shelf
            firstOf: Shelf @relation(name: "first_book")
        }"#;
    workers::block_on(async {
        for (sdl, root, list, child, link) in [
            (CATEGORY, "Category", "children", "Category", "_parentID"),
            (SHELF, "Shelf", "books", "Book", "_shelfID"),
        ] {
            for storage in STORAGES {
                let node = Node::with_sdl(sdl).await;
                let parent = node.create(root, r#"{name: "root"}"#).await;
                let mut children = Vec::new();
                for name in ["p", "q", "r", "s", "t"] {
                    let id = node
                        .create(child, &format!(r#"{{name: "{name}", {link}: "{parent}"}}"#))
                        .await;
                    children.push((id, name));
                }
                let written = children.clone();
                children.sort();
                assert_ne!(children, written, "{root}: written in docID order");
                for (view, clause, count) in [("AllView", "", 5), ("FirstView", "(limit: 2)", 2)] {
                    node.view(
                        &format!(
                            r#"{root}(filter: {{name: {{_eq: "root"}}}}) {{ name {list}{clause} {{ name }} }}"#
                        ),
                        &format!(
                            "type {view} @storage(mode: {storage}) \
                             {{ name: String {list}: [{view}Child] }} \
                             interface {view}Child {{ name: String }}"
                        ),
                    )
                    .await;
                    let expected: Vec<Value> = children[..count]
                        .iter()
                        .map(|(_, name)| json!({ "name": name }))
                        .collect();
                    assert_eq!(
                        node.rows(view, &format!("name {list} {{ name }}")).await,
                        json!([{ "name": "root", list: expected }]),
                        "{view} {root} {storage}"
                    );
                }
            }
        }
    })
    .unwrap();
}

/// An aggregate's own `limit` takes the documents docID order puts first.
#[test]
#[mantra_macros::req_test("defra.view.order.nested")]
fn an_aggregate_limit_takes_the_first_documents_in_docid_order() {
    workers::block_on(async {
        for storage in STORAGES {
            let node = Node::new().await;
            let author = node.create("Author", r#"{name: "A"}"#).await;
            let mut books = Vec::new();
            for (title, rating) in [("p", 1), ("q", 10), ("r", 100)] {
                let id = node
                    .create(
                        "Book",
                        &format!(
                            r#"{{title: "{title}", rating: {rating}, _authorID: "{author}"}}"#
                        ),
                    )
                    .await;
                books.push((id, rating));
            }
            books.sort();
            node.view(
                "Author { name top: SUM(books: {field: rating, limit: 2}) }",
                &format!("type AuthorView @storage(mode: {storage}) {{ name: String top: Int }}"),
            )
            .await;
            assert_eq!(
                node.rows("AuthorView", "name top").await,
                json!([{"name": "A", "top": books[0].1 + books[1].1}]),
                "{storage}"
            );
        }
    })
    .unwrap();
}

/// A view's `groupBy` groups its outputs.
#[test]
#[mantra_macros::req_test("defra.view.stored_query")]
fn a_group_by_view_groups_its_outputs() {
    workers::block_on(async {
        for storage in STORAGES {
            let node = Node::new().await;
            for (title, genre) in [("p", "sf"), ("q", "sf"), ("r", "crime")] {
                node.create(
                    "Book",
                    &format!(r#"{{title: "{title}", rating: 1, genre: "{genre}"}}"#),
                )
                .await;
            }
            node.view(
                "Book(groupBy: [genre]) { genre books: COUNT(GROUP: {}) }",
                &format!("type GenreView @storage(mode: {storage}) {{ genre: String books: Int }}"),
            )
            .await;
            let mut rows = node.rows("GenreView", "genre books").await;
            rows.as_array_mut()
                .unwrap()
                .sort_by_key(|row| row["genre"].as_str().unwrap().to_string());
            assert_eq!(
                rows,
                json!([{"genre": "crime", "books": 1}, {"genre": "sf", "books": 2}]),
                "{storage}"
            );
        }
    })
    .unwrap();
}
