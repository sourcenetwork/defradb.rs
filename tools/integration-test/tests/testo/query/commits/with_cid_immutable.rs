//! The one block holding a document's `@immutable` fields is one commit,
//! `_immutable`, on every path that reaches it, and a `fieldName` filter finds
//! it under any field it carries. Go has no `@immutable`, so these run only
//! against the Rust node; the introspection of `Commit.fields` runs on every
//! client, because the field is on the type with or without `@immutable`.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, UpdateDoc};
use integration_test::m;
use integration_test::scenario::{captures, Common, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};
use testo::action::ActionInstance;

type Action = ActionInstance<Actions>;

/// Go has no `@immutable`.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const BOOK_SDL: &str =
    "type Book { title: String @immutable  plot: String @immutable  year: Int @immutable  genre: String }";

/// The shared block's `delta`: the DAG-CBOR map of `plot`, `year` and `title`
/// to the CBOR of "Sand", 1965 and "Dune".
const BOOK_DELTA: &str = "o2RwbG90RWRTYW5kZHllYXJDGQetZXRpdGxlRWREdW5l";

/// The same map without `title`, for a book whose title is encrypted.
const PLOT_AND_YEAR_DELTA: &str = "omRwbG90RWRTYW5kZHllYXJDGQet";

fn books() -> Action {
    AddCollection {
        sdl: BOOK_SDL.into(),
        ..Default::default()
    }
    .into()
}

fn add_book(genre: &str, capture: &str) -> Action {
    AddDoc {
        collection: "Book".into(),
        doc_map: Some(json!({ "title": "Dune", "plot": "Sand", "year": 1965, "genre": genre })),
        common: Common {
            capture: captures([(capture, "/docID")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// Update the captured `book`'s only mutable field.
fn update_genre(genre: &str) -> Action {
    UpdateDoc {
        collection: "Book".into(),
        doc_id: Text::reference("book"),
        doc_map: json!({ "genre": genre }),
        expected_data: json!({}),
        ..Default::default()
    }
    .into()
}

/// `request`, answered by `expected` with the list at `unordered` in any order.
fn request(request: impl Into<Text>, expected: Value, unordered: &[&str]) -> Action {
    Request {
        request: request.into(),
        expected_data: expected,
        common: Common {
            unordered_documents: unordered.iter().map(|path| (*path).into()).collect(),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

/// `before`, the captured CID of the shared block, then `after`.
fn with_immutable_cid(before: &str, after: &str) -> Text {
    Text::concat([
        Text::from(before),
        Text::reference("immutable"),
        Text::from(after),
    ])
}

fn capture_immutable_cid() -> Action {
    Request {
        request: r#"query { _commits(filter: {fieldName: {_eq: "_immutable"}}) { cid } }"#.into(),
        common: Common {
            capture: captures([("immutable", "/data/_commits/0/cid")]),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn run(actions: Vec<Action>) {
    TestCase {
        id: integration_test::scenario_id!(),
        actions,
        client_types: Some(CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// The shared block's commit, as every path lists it.
fn shared() -> Value {
    json!({
        "cid": m::same("block"),
        "fieldName": "_immutable",
        "fields": ["plot", "title", "year"],
        "delta": BOOK_DELTA,
    })
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn immutable_block_is_one_commit_on_every_path() {
    let genre =
        json!({ "cid": m::cid(), "fieldName": "genre", "fields": null, "delta": "ZXNjaWZp" });
    let composite = json!({ "cid": m::cid(), "fieldName": "_C", "fields": null, "delta": null });
    let selection = "cid fieldName fields delta";
    run(vec![
        books(),
        add_book("scifi", "book"),
        // The document's history, with and without a docID and by height.
        request(
            format!("query {{ _commits {{ {selection} }} }}"),
            json!({ "_commits": [shared(), genre.clone(), composite.clone()] }),
            &["/data/_commits"],
        ),
        request(
            Text::concat([
                Text::from(r#"query { _commits(docID: [""#),
                Text::reference("book"),
                Text::from(format!(r#""]) {{ {selection} }} }}"#)),
            ]),
            json!({ "_commits": [shared(), genre.clone(), composite.clone()] }),
            &["/data/_commits"],
        ),
        request(
            Text::concat([
                Text::from(r#"query { _commits(docID: [""#),
                Text::reference("book"),
                Text::from(format!(
                    r#""], filter: {{height: {{_eq: 1}}}}) {{ {selection} }} }}"#
                )),
            ]),
            json!({ "_commits": [shared(), genre.clone(), composite.clone()] }),
            &["/data/_commits"],
        ),
        capture_immutable_cid(),
        request(
            with_immutable_cid(
                r#"query { _commits(cid: ""#,
                &format!(r#"") {{ {selection} }} }}"#),
            ),
            json!({ "_commits": [shared()] }),
            &[],
        ),
        // Under the composite's links, listed or in `_version`.
        request(
            format!(
                r#"query {{ _commits(filter: {{fieldName: {{_eq: "_C"}}}}) {{ fields links {{ {selection} }} }} }}"#
            ),
            json!({ "_commits": [{ "fields": null, "links": [shared(), genre.clone()] }] }),
            &["/data/_commits/0/links"],
        ),
        request(
            format!("query {{ Book {{ _version {{ fields links {{ {selection} }} }} }} }}"),
            json!({ "Book": [{ "_version": [{ "fields": null, "links": [shared(), genre] }] }] }),
            &["/data/Book/0/_version/0/links"],
        ),
        // Its delta is a map, so a sum over deltas leaves it out.
        request(
            with_immutable_cid(
                r#"query { _commits(cid: ""#,
                r#"") { fieldName SUM(field: delta) } }"#,
            ),
            json!({ "_commits": [{ "fieldName": "_immutable", "SUM": 0 }] }),
            &[],
        ),
        // A second document with the same immutable values owns the same
        // block: one commit for each owner.
        add_book("epic", "other"),
        request(
            with_immutable_cid(r#"query { _commits(cid: ""#, r#"") { docID fieldName } }"#),
            json!({ "_commits": [
                { "docID": m::r("book"), "fieldName": "_immutable" },
                { "docID": m::r("other"), "fieldName": "_immutable" },
            ] }),
            &["/data/_commits"],
        ),
        request(
            r#"query { _commits(filter: {fieldName: {_eq: "_immutable"}}) { cid docID fieldName } }"#,
            json!({ "_commits": [
                { "cid": m::same("block"), "docID": m::r("book"), "fieldName": "_immutable" },
                { "cid": m::same("block"), "docID": m::r("other"), "fieldName": "_immutable" },
            ] }),
            &["/data/_commits"],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn field_name_filter_matches_the_carried_fields() {
    let filtered = |filter: &str, names: &[&str]| {
        let rows: Vec<Value> = names
            .iter()
            .map(|name| json!({ "fieldName": name }))
            .collect();
        request(
            format!("query {{ _commits(filter: {filter}) {{ fieldName }} }}"),
            json!({ "_commits": rows }),
            &["/data/_commits"],
        )
    };
    let by_cid = |filter: &str, expected: Value| {
        request(
            with_immutable_cid(
                r#"query { _commits(cid: ""#,
                &format!(r#"", filter: {filter}) {{ fieldName }} }}"#),
            ),
            json!({ "_commits": expected }),
            &[],
        )
    };
    run(vec![
        books(),
        add_book("scifi", "book"),
        capture_immutable_cid(),
        by_cid(
            r#"{fieldName: {_eq: "title"}}"#,
            json!([{ "fieldName": "_immutable" }]),
        ),
        by_cid(r#"{fieldName: {_neq: "title"}}"#, json!([])),
        by_cid(r#"{fieldName: {_eq: "genre"}}"#, json!([])),
        filtered(r#"{fieldName: {_eq: "title"}}"#, &["_immutable"]),
        filtered(r#"{fieldName: {_eq: "plot"}}"#, &["_immutable"]),
        filtered(r#"{fieldName: {_eq: "_immutable"}}"#, &["_immutable"]),
        filtered(r#"{fieldName: {_eq: "genre"}}"#, &["genre"]),
        filtered(r#"{fieldName: {_eq: "missing"}}"#, &[]),
        filtered(r#"{fieldName: {_in: ["title", "plot"]}}"#, &["_immutable"]),
        filtered(
            r#"{fieldName: {_in: ["year", "genre"]}}"#,
            &["_immutable", "genre"],
        ),
        filtered(r#"{fieldName: {_neq: "title"}}"#, &["_C", "genre"]),
        filtered(r#"{fieldName: {_neq: "_immutable"}}"#, &["_C", "genre"]),
        filtered(r#"{fieldName: {_neq: "genre"}}"#, &["_C", "_immutable"]),
        filtered(r#"{fieldName: {_nin: ["year"]}}"#, &["_C", "genre"]),
        filtered(r#"{fieldName: {_nin: ["genre", "_C"]}}"#, &["_immutable"]),
        filtered(
            r#"{_or: [{fieldName: {_eq: "title"}}, {fieldName: {_eq: "genre"}}]}"#,
            &["_immutable", "genre"],
        ),
        filtered(
            r#"{_and: [{fieldName: {_neq: "title"}}, {fieldName: {_neq: "genre"}}]}"#,
            &["_C"],
        ),
        filtered(
            r#"{_and: [{fieldName: {_in: ["plot"]}}, {height: {_eq: 1}}]}"#,
            &["_immutable"],
        ),
        filtered(
            r#"{_or: [{_and: [{fieldName: {_nin: ["plot"]}}]}, {fieldName: {_eq: "year"}}]}"#,
            &["_C", "_immutable", "genre"],
        ),
        // Nested links filter by the same rule.
        request(
            r#"query {
                _commits(filter: {fieldName: {_eq: "_C"}}) {
                    carried: links(filter: {fieldName: {_eq: "title"}}) { fieldName }
                    others: links(filter: {fieldName: {_neq: "title"}}) { fieldName }
                    any: links(filter: {fieldName: {_in: ["plot", "genre"]}}) { fieldName }
                }
            }"#,
            json!({ "_commits": [{
                "carried": [{ "fieldName": "_immutable" }],
                "others": [{ "fieldName": "genre" }],
                "any": [{ "fieldName": "_immutable" }, { "fieldName": "genre" }],
            }] }),
            &["/data/_commits/0/any"],
        ),
        request(
            r#"query { Book { _version { links(filter: {fieldName: {_in: ["plot"]}}) { fieldName } } } }"#,
            json!({ "Book": [{ "_version": [{ "links": [{ "fieldName": "_immutable" }] }] }] }),
            &[],
        ),
        // Grouping takes the name as the commit reports it.
        request(
            "query { _commits(groupBy: [fieldName]) { fieldName } }",
            json!({ "_commits": [
                { "fieldName": "_C" },
                { "fieldName": "_immutable" },
                { "fieldName": "genre" },
            ] }),
            &["/data/_commits"],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn encrypted_immutable_field_keeps_its_own_commit() {
    run(vec![
        books(),
        AddDoc {
            collection: "Book".into(),
            doc_map: Some(
                json!({ "title": "Dune", "plot": "Sand", "year": 1965, "genre": "scifi" }),
            ),
            encrypted_fields: Some(vec!["title".into()]),
            ..Default::default()
        }
        .into(),
        request(
            "query { _commits { fieldName fields } }",
            json!({ "_commits": [
                { "fieldName": "_C", "fields": null },
                { "fieldName": "_immutable", "fields": ["plot", "year"] },
                { "fieldName": "genre", "fields": null },
                { "fieldName": "title", "fields": null },
            ] }),
            &["/data/_commits"],
        ),
        request(
            r#"query { _commits(filter: {fieldName: {_eq: "title"}}) { fieldName fields } }"#,
            json!({ "_commits": [{ "fieldName": "title", "fields": null }] }),
            &[],
        ),
        request(
            r#"query { _commits(filter: {fieldName: {_eq: "plot"}}) { fieldName delta } }"#,
            json!({ "_commits": [{ "fieldName": "_immutable", "delta": PLOT_AND_YEAR_DELTA }] }),
            &[],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn commit_fields_introspects_as_a_string_list() {
    TestCase {
        id: integration_test::scenario_id!(),
        actions: vec![
            AddCollection {
                sdl: "type Users { name: String }".into(),
                ..Default::default()
            }
            .into(),
            request(
                r#"query {
                    __type(name: "Commit") {
                        fields { name type { kind name ofType { kind name } } }
                    }
                }"#,
                json!({ "__type": { "fields": m::contains(json!([{
                    "name": "fields",
                    "type": {
                        "kind": "LIST",
                        "name": null,
                        "ofType": { "kind": "SCALAR", "name": "String" },
                    },
                }])) } }),
                &[],
            ),
        ],
        ..Default::default()
    }
    .execute();
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn shared_commit_below_a_head_is_one_commit_and_filtered_by_its_fields() {
    let genre =
        json!({ "cid": m::cid(), "fieldName": "genre", "fields": null, "delta": "ZXNjaWZp" });
    let below_head = r#"heads {
        links { cid fieldName fields delta }
        carried: links(filter: {fieldName: {_eq: "title"}}) { cid fieldName fields delta }
        others: links(filter: {fieldName: {_neq: "title"}}) { cid fieldName fields delta }
    }"#;
    // The update's composite links only the new `genre`; its head is the
    // create's composite, which links the shared block.
    let head = json!([{
        "links": [shared(), genre.clone()],
        "carried": [shared()],
        "others": [genre],
    }]);
    run(vec![
        books(),
        add_book("scifi", "book"),
        update_genre("epic"),
        request(
            format!(
                r#"query {{
                    _commits(filter: {{fieldName: {{_eq: "_C"}}}}, order: {{height: DESC}}, limit: 1) {{
                        height
                        {below_head}
                    }}
                }}"#
            ),
            json!({ "_commits": [{ "height": 2, "heads": head.clone() }] }),
            &["/data/_commits/0/heads/0/links"],
        ),
        request(
            format!("query {{ Book {{ _version {{ height {below_head} }} }} }}"),
            json!({ "Book": [{ "_version": [
                { "height": 2, "heads": head },
                { "height": 1, "heads": [] },
            ] }] }),
            &["/data/Book/0/_version/0/heads/0/links"],
        ),
    ]);
}

#[test]
#[mantra_macros::req_test("defra.commits.immutable_block")]
fn collection_commits_carry_no_fields_and_outlast_a_carried_name_filter() {
    let previous = || json!([{ "height": 1, "fieldName": null, "fields": null }]);
    run(vec![
        AddCollection {
            sdl: BOOK_SDL
                .replacen("type Book", "type Book @branchable", 1)
                .into(),
            ..Default::default()
        }
        .into(),
        add_book("scifi", "book"),
        update_genre("epic"),
        request(
            r#"query { _commits(filter: {fieldName: {_eq: null}}, order: {height: ASC}) { height fields } }"#,
            json!({ "_commits": [
                { "height": 1, "fields": null },
                { "height": 2, "fields": null },
            ] }),
            &[],
        ),
        // A collection commit's head is the collection commit before it, which
        // has no name and carries nothing.
        request(
            r#"query {
                _commits(filter: {fieldName: {_eq: null}}, order: {height: DESC}, limit: 1) {
                    neq: heads(filter: {fieldName: {_neq: "title"}}) { height fieldName fields }
                    nin: heads(filter: {fieldName: {_nin: ["title"]}}) { height fieldName fields }
                    titled: heads(filter: {fieldName: {_eq: "title"}}) { height fieldName fields }
                }
            }"#,
            json!({ "_commits": [{ "neq": previous(), "nin": previous(), "titled": [] }] }),
            &[],
        ),
    ]);
}
