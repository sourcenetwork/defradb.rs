//! A `BM25` search on a collection whose query also filters on an indexed
//! scalar field scores that field's documents, not the collection's (#4335).
//!
//! The cost is read from the plan, not from a clock: `bm25Node.docsScored` is
//! how many documents the search scored. Growing the collection without growing
//! the filtered set must not grow it, and the rows and scores must be the ones
//! the query returns without the narrowing.

use integration_test::actions::{Actions, AddCollection, AddDoc, Request};
use integration_test::m;
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

const RUST_CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

const SDL: &str = r#"
type Memory {
    memory: String @fulltext
    user_id: String @index
}
"#;

/// The same documents behind the first field of a composite index.
const COMPOSITE: &str = r#"
type Memory @index(includes: [{field: "user_id"}, {field: "kind"}]) {
    memory: String @fulltext
    user_id: String
    kind: String
}
"#;

/// One document per `user_id`, which the index holds to be unique.
const UNIQUE: &str = r#"
type Memory {
    memory: String @fulltext
    user_id: String @index(unique: true)
}
"#;

const TERM: &str = "alpha";

fn collection() -> Actions {
    collection_of(SDL)
}

fn collection_of(sdl: &str) -> Actions {
    AddCollection {
        sdl: sdl.into(),
        ..Default::default()
    }
    .into()
}

/// `count` documents for `user` from `start` on, each holding [`TERM`] and
/// `n` fillers, so their scores differ and two batches never collide.
fn memories(user: &str, start: usize, count: usize) -> Actions {
    let docs: Vec<Value> = (start..start + count)
        .map(|i| {
            let filler = "filler ".repeat(i);
            json!({
                "memory": format!("{TERM} {filler}for {user}"),
                "user_id": user,
            })
        })
        .collect();
    AddDoc {
        collection: "Memory".into(),
        docs: Some(docs),
        ..Default::default()
    }
    .into()
}

fn request(request: String, expected: Value) -> Actions {
    Request {
        request: request.into(),
        expected_data: expected,
        ..Default::default()
    }
    .into()
}

fn case(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        actions: actions.into_iter().map(Into::into).collect(),
        client_types: Some(RUST_CLIENTS),
        ..Default::default()
    }
    .execute();
}

/// The `u0` query under `@explain(type: execute)`, whose search scored `kept`
/// of the documents it was given, over a scan that then ends.
fn explained_search(kept: u64) -> Actions {
    explained_filter(r#"{user_id: {_eq: "u0"}}"#, kept)
}

/// A query on `filter` under `@explain(type: execute)`, whose search scored
/// `kept` documents and was then pulled for each of them.
fn explained_filter(filter: &str, kept: u64) -> Actions {
    request(
        format!(
            r#"query @explain(type: execute) {{
                Memory(filter: {filter}) {{
                    memory
                    score: BM25(query: "{TERM}", fields: ["memory"])
                }}
            }}"#
        ),
        m::explain_target(
            "bm25Node",
            false,
            0,
            json!({
                "iterations": kept + 1,
                "query": TERM,
                "docsScored": kept,
            }),
        ),
    )
}

/// The same four `u0` documents, with four other documents beside them and then
/// with forty. The search scores four either way: the filter names them, so the
/// other user's documents are never scored.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn a_scalar_filter_bounds_the_documents_scored() {
    case(
        integration_test::scenario_id!(),
        vec![
            collection(),
            memories("u0", 0, 4),
            memories("u1", 0, 4),
            explained_search(4),
            // More documents for another user do not change what is scored, nor
            // what the scan hands the search: the filter still names four.
            memories("u1", 4, 36),
            explained_search(4),
        ],
    );
}

/// A filter matching nothing scores nothing, whatever the collection holds:
/// the search is handed no candidates and reads no postings, rather than
/// walking the corpus to find nothing.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn a_filter_matching_nothing_scores_nothing() {
    case(
        integration_test::scenario_id!(),
        vec![
            collection(),
            memories("u0", 0, 4),
            memories("u1", 0, 40),
            request(
                format!(
                    r#"query {{
                        Memory(filter: {{user_id: {{_eq: "absent"}}}}) {{
                            memory
                            score: BM25(query: "{TERM}", fields: ["memory"])
                        }}
                    }}"#
                ),
                json!({ "Memory": [] }),
            ),
            // The scan read no documents, so the search scored none: a search
            // that walked the corpus would report the corpus here.
            request(
                format!(
                    r#"query @explain(type: execute) {{
                        Memory(filter: {{user_id: {{_eq: "absent"}}}}) {{
                            memory
                            score: BM25(query: "{TERM}", fields: ["memory"])
                        }}
                    }}"#
                ),
                m::explain_target(
                    "bm25Node",
                    false,
                    0,
                    json!({ "docsScored": 0, "iterations": 1, "query": TERM }),
                ),
            ),
        ],
    );
}

/// The narrowed search answers what the unnarrowed one answers for the same
/// documents: each `u0` document keeps its score, and a `limit` with an
/// `offset` pages those documents the same way.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn a_narrowed_search_scores_as_the_full_one_does() {
    let scored = format!(r#"score: BM25(query: "{TERM}", fields: ["memory"])"#);
    // Both steps order by `memory`, so each position lines up, and `same`
    // binds the first step's score for a document and requires the second's to
    // match it.
    let row = |user: &str, i: usize| {
        json!({
            "user_id": user,
            "memory": format!("{TERM} {}for {user}", "filler ".repeat(i)),
            "score": m::same(&format!("{user}-{i}")),
        })
    };
    // Ordered by `memory`, as the queries ask, so a `same` binding lines the
    // two steps' rows up.
    let rows = |user: &str| {
        let mut rows: Vec<Value> = (0..4).map(|i| row(user, i)).collect();
        rows.sort_by_key(|row| row["memory"].as_str().unwrap().to_owned());
        rows
    };
    let u0 = rows("u0");
    let mut all = u0.clone();
    all.extend(rows("u1"));
    all.sort_by_key(|row| row["memory"].as_str().unwrap().to_owned());
    case(
        integration_test::scenario_id!(),
        vec![
            collection(),
            memories("u0", 0, 4),
            memories("u1", 0, 4),
            // Every document's score, unfiltered.
            request(
                format!(
                    r#"query {{ Memory(order: {{memory: ASC}}) {{
                        memory user_id {scored}
                    }} }}"#
                ),
                json!({ "Memory": all }),
            ),
            // The narrowed query returns its own documents with those scores.
            request(
                format!(
                    r#"query {{ Memory(filter: {{user_id: {{_eq: "u0"}}}}, order: {{memory: ASC}}) {{
                        memory user_id {scored}
                    }} }}"#
                ),
                json!({ "Memory": u0 }),
            ),
            // And a page of it, offset past the first document.
            request(
                format!(
                    r#"query {{ Memory(filter: {{user_id: {{_eq: "u0"}}}}, order: {{memory: ASC}}, limit: 2, offset: 1) {{
                        memory user_id {scored}
                    }} }}"#
                ),
                json!({ "Memory": u0[1..3] }),
            ),
        ],
    );
}

/// A set of values names its documents as an equality does: the third user's
/// documents beside the two users the set names are never scored, however many
/// of them there are. A null equality does the same for the documents holding no
/// value.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn an_in_filter_bounds_the_documents_scored() {
    let in_u0_u1 = r#"{user_id: {_in: ["u0", "u1"]}}"#;
    case(
        integration_test::scenario_id!(),
        vec![
            collection(),
            memories("u0", 0, 4),
            memories("u1", 0, 3),
            memories("u2", 0, 4),
            explained_filter(in_u0_u1, 7),
            memories("u2", 4, 36),
            explained_filter(in_u0_u1, 7),
            // A null equality names the documents holding no value: one here,
            // beside the forty-three that hold one.
            AddDoc {
                collection: "Memory".into(),
                docs: Some(vec![json!({ "memory": format!("{TERM} nobody") })]),
                ..Default::default()
            }
            .into(),
            explained_filter("{user_id: {_eq: null}}", 1),
            explained_filter(in_u0_u1, 7),
        ],
    );
}

/// The first field of a composite index serves a filter on it alone, and
/// names its documents the same way.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn a_composite_prefix_bounds_the_documents_scored() {
    case(
        integration_test::scenario_id!(),
        vec![
            collection_of(COMPOSITE),
            memories("u0", 0, 4),
            memories("u1", 0, 4),
            explained_search(4),
            memories("u1", 4, 36),
            explained_search(4),
        ],
    );
}

/// A unique index holds one document per value, so a set of values names that
/// many documents, whatever else the collection holds.
#[test]
#[mantra_macros::req_test("defra.bm25.filtered_cost")]
fn a_unique_index_bounds_the_documents_scored() {
    let single = |user: &str| {
        let docs: Vec<Value> = vec![json!({
            "memory": format!("{TERM} {}for {user}", "filler ".repeat(user.len())),
            "user_id": user,
        })];
        AddDoc {
            collection: "Memory".into(),
            docs: Some(docs),
            ..Default::default()
        }
        .into()
    };
    let mut actions = vec![collection_of(UNIQUE), single("u0"), single("u1")];
    actions.extend((0..4).map(|i| single(&format!("other-{i}"))));
    actions.push(explained_filter(r#"{user_id: {_in: ["u0", "u1"]}}"#, 2));
    actions.extend((4..40).map(|i| single(&format!("other-{i}"))));
    actions.push(explained_filter(r#"{user_id: {_in: ["u0", "u1"]}}"#, 2));
    case(integration_test::scenario_id!(), actions);
}
