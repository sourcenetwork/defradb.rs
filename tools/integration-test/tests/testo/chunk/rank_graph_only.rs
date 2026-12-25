//! A graph-only similarity (`includePending: false`) on a `@chunk` parent
//! follows its chunks' vector index (`defra.query.simple.similarity.graph_only`).

use integration_test::actions::{Actions, AddCollection, AddDoc, Request, SubscriptionRequest};
use integration_test::m;
use integration_test::scenario::{captures, Common, Eventually, Text};
use integration_test::test_case::TestCase;
use integration_test::ClientType;
use serde_json::{json, Value};

use super::embed_support::{article_schema, model_embedded};
use super::rank_support::{add_article, add_article_about, ranked, score};
use super::support::CHUNKS;

/// Rust-only: Go has neither the option nor DISKANN.
const CLIENTS: &[ClientType] = &[ClientType::InProcess, ClientType::RustHttp, ClientType::Cli];

/// The HTTP handler runs the open check; the in-process client opens a
/// subscription without passing through it.
const SUBSCRIPTION_CLIENTS: &[ClientType] = &[ClientType::RustHttp];

/// An untrained DISKANN index on the chunks: under 1024 vectors it has no
/// graph, every vector is in its exact staging set and nothing is pending.
const UNTRAINED_DISKANN: &str =
    "dimensions: 3, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}";

/// A deferred HNSW index on the chunks: its graph search leaves out the
/// backlog a drain has not applied yet.
const DEFERRED_HNSW: &str = "dimensions: 3, maintenance: DEFERRED, hnsw: {metric: COSINE}";

const UNROUTED_ERROR: &str = "_similarity on body_v with 'includePending: false' must be answered \
     from its vector index";

fn articles(index: &str) -> Vec<Actions> {
    vec![
        model_embedded(&[]),
        AddCollection {
            sdl: article_schema(None, index, "", ""),
            ..Default::default()
        }
        .into(),
        add_article_about("late", &["music", "rivers"], None),
        add_article_about("half", &["rivers and engines"], None),
        // No body, so no chunks and nothing in the index.
        add_article(json!({ "title": "empty" }), None, None),
    ]
}

/// The three articles nearest to rivers, graph-only.
fn graph_only(expected: Value, eventually: bool) -> Actions {
    Request {
        request: "query { Article(order: {_alias: {sim: DESC}}, limit: 3) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false}) } }".into(),
        expected_data: json!({ "Article": expected }),
        common: Common {
            eventually: eventually.then(Eventually::default),
            ..Default::default()
        },
        ..Default::default()
    }
    .into()
}

fn run(id: &'static str, actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(CLIENTS),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

fn run_over(id: &'static str, clients: &'static [ClientType], actions: Vec<Actions>) {
    TestCase {
        id,
        client_types: Some(clients),
        ..TestCase::from_actions(actions)
    }
    .execute();
}

/// The grouped chunks' graph-only query: `GROUP` holds the similarity.
fn grouped_graph_only() -> String {
    format!(
        "{CHUNKS}(groupBy: [_sourceID], limit: 2) {{
            _sourceID
            GROUP(limit: 2, order: {{_alias: {{score: DESC}}}}) {{
                text score: SIMILARITY(body_v: {{vector: [1, 0, 0], includePending: false}})
            }}
        }}"
    )
}

fn found() -> Vec<Value> {
    vec![
        json!({ "title": "late", "sim": score([1.0, 0.0, 0.0]) }),
        json!({ "title": "half", "sim": score([1.0, 1.0, 0.0]) }),
    ]
}

/// A graph-only search that runs out keeps the parents it found and reads no
/// collection: `empty`, which a collection scan would add with a null score,
/// is left out. The drain applies the chunks to the graph after each commit,
/// so the query is asked until it has.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk")]
fn a_graph_only_chunk_page_keeps_the_parents_it_found() {
    let mut actions = articles(DEFERRED_HNSW);
    actions.push(graph_only(json!(found()), true));
    run(integration_test::scenario_id!(), actions);
}

/// An untrained index leaves nothing out, so a graph-only page it cannot fill
/// is topped up from the collection, as the default page is.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk")]
fn an_untrained_graph_only_chunk_page_reads_the_collection() {
    let mut all = found();
    all.push(json!({ "title": "empty", "sim": Value::Null }));
    let mut actions = articles(UNTRAINED_DISKANN);
    actions.extend([
        ranked(", limit: 3", json!(all.clone())).into(),
        graph_only(json!(all), false),
    ]);
    run(integration_test::scenario_id!(), actions);
}

/// A docID query is not routed, so a graph-only one on a chunk index that
/// keeps pending writes is refused rather than scored exactly.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk.refused_by_the_index")]
fn a_graph_only_doc_id_query_on_a_chunk_index_is_refused() {
    run(
        integration_test::scenario_id!(),
        vec![
            model_embedded(&[]),
            AddCollection {
                sdl: article_schema(None, UNTRAINED_DISKANN, "", ""),
                ..Default::default()
            }
            .into(),
            add_article(
                json!({ "title": "late", "body": super::rank_support::body_about(&["rivers"]) }),
                None,
                Some("late"),
            ),
            Request {
                request: Text::concat([
                    Text::from(r#"query { Article(docID: ""#),
                    Text::reference("late"),
                    Text::from(
                        r#"", order: {_alias: {sim: DESC}}, limit: 1) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false}) } }"#,
                    ),
                ]),
                expected_error: Some(UNROUTED_ERROR.into()),
                ..Default::default()
            }
            .into(),
        ],
    );
}

/// The same refusal covers a one-to-many child whose similarity field is a
/// `@chunk` field: the child does not route through the chunk index, so a
/// graph-only query would otherwise score every chunk exactly.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk.refused_by_the_index")]
fn a_nested_graph_only_query_on_a_chunk_index_is_refused() {
    let mut actions = vec![
        model_embedded(&[]),
        AddCollection {
            sdl: article_schema(
                None,
                UNTRAINED_DISKANN,
                r#"series: Series @relation(name: "series_articles")"#,
                r#"type Series { title: String articles: [Article] @relation(name: "series_articles") }"#,
            ),
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Series".into(),
            doc_map: Some(json!({ "title": "series" })),
            common: Common {
                capture: captures([("series", "/docID")]),
                ..Default::default()
            },
            ..Default::default()
        }
        .into(),
        AddDoc {
            collection: "Article".into(),
            doc_map: Some(json!({
                "title": "late",
                "body": "Paragraph 0 is about rivers and nothing else.",
                "_seriesID": m::r("series"),
            })),
            ..Default::default()
        }
        .into(),
    ];
    actions.push(
        Request {
            request: "query { Series { articles(order: {_alias: {sim: DESC}}, limit: 1) { title sim: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false}) } } }".into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// Chunks grouped by their source rank every chunk of the collection, which
/// the index does not answer, so a graph-only grouped query on a chunk index
/// that keeps pending writes is refused as well.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk.refused_by_the_index")]
fn a_graph_only_grouped_chunk_query_is_refused() {
    let mut actions = articles(UNTRAINED_DISKANN);
    actions.push(
        Request {
            request: format!("query {{ {} }}", grouped_graph_only()).into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// A GROUP's similarity reads the parent's chunk index, so it is refused the same way.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.chunk.refused_by_the_index")]
fn a_graph_only_grouped_query_on_a_chunk_embedding_is_refused() {
    let mut actions = articles(UNTRAINED_DISKANN);
    actions.push(
        Request {
            request: "query { Article(groupBy: [title], limit: 2) { title GROUP(limit: 2, order: {_alias: {score: DESC}}) { score: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false}) } } }".into(),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run(integration_test::scenario_id!(), actions);
}

/// A `GROUP` is a virtual field, not a relation, so the open check resolves it
/// through its parent collection.
#[test]
#[mantra_macros::req_test("defra.query.simple.similarity.graph_only.subscription")]
fn a_graph_only_grouped_chunk_subscription_is_refused_before_opening() {
    let mut actions = articles(UNTRAINED_DISKANN);
    actions.push(
        SubscriptionRequest {
            subscription: "stream".into(),
            request: Some(format!("subscription {{ {} }}", grouped_graph_only()).into()),
            expected_error: Some(UNROUTED_ERROR.into()),
            ..Default::default()
        }
        .into(),
    );
    run_over(
        integration_test::scenario_id!(),
        SUBSCRIPTION_CLIENTS,
        actions,
    );
}
