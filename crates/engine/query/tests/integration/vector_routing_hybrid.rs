//! The hybrid retrieval query `db-search` emits, driven through the real
//! parser and the real extraction.

use query::planner::vector_routing::{
    refuse_unrouted_graph_only, route, similarity_query, NotRouted,
};
use schema::{
    DistanceMetric, HnswParams, IndexDescription, IndexedFieldDescription, VectorAlgorithm,
    VectorIndexDescription, VectorIndexMaintenance,
};

const BM25_ALIAS: &str = "dense_v1_bm25_score";
const SIMILARITY_ALIAS: &str = "dense_v1_similarity_score";

const VECTOR: [f64; 4] = [0.1, 0.2, 0.3, 0.4];

fn vector_index() -> Vec<IndexDescription> {
    vector_index_with(VectorIndexMaintenance::Sync)
}

fn vector_index_with(maintenance: VectorIndexMaintenance) -> Vec<IndexDescription> {
    vec![index(5, DistanceMetric::Dot, maintenance)]
}

fn index(id: u32, metric: DistanceMetric, maintenance: VectorIndexMaintenance) -> IndexDescription {
    IndexDescription {
        name: format!("by_embedding_{id}"),
        id,
        fields: vec![IndexedFieldDescription {
            name: "embedding".to_string(),
            descending: false,
        }],
        unique: false,
        kind: None,
        auto_generated: false,
    }
    .as_vector(VectorIndexDescription {
        algorithm: VectorAlgorithm::Hnsw,
        metric,
        dimensions: VECTOR.len() as u32,
        hnsw: Some(HnswParams::default()),
        ivfpq: None,
        ivfflat: None,
        ssg: None,
        diskann: None,
        maintenance,
        deferred: None,
    })
}

fn hybrid_query(filter: Option<&str>, order_alias: &str, limit: usize) -> String {
    let vector = VECTOR
        .iter()
        .map(|component| component.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let filter = filter.map_or(String::new(), |filter| format!("filter: {filter}\n    "));
    format!(
        r#"{{
  Article(
    {filter}order: {{ _alias: {{ {order_alias}: DESC }} }}
    limit: {limit}
  ) {{
    _docID
    {BM25_ALIAS}: BM25(query: "neural retrieval", fields: [title, body])
    {SIMILARITY_ALIAS}: SIMILARITY(embedding: {{vector: [{vector}]}})
    title
  }}
}}"#
    )
}

fn parse(query: &str) -> query::mapper::Select {
    let mut selects = query::parse_query(query).expect("the hybrid query must parse");
    assert_eq!(selects.len(), 1, "one top-level field");
    selects.remove(0)
}

fn route_query(query: &str) -> Result<query::planner::vector_routing::VectorRoute, NotRouted> {
    route(&similarity_query(&parse(query)), &vector_index()).map_err(|error| match error {
        query::error::QueryError::VectorRouting(reason) => reason,
        other => panic!("unexpected routing boundary error: {other}"),
    })
}

#[test]
fn the_dense_ranked_hybrid_query_routes() {
    let filter = r#"{_and: [{status: {_eq: "published"}}, {_docID: {_nin: ["bae-1", "bae-2"]}}]}"#;
    let query = hybrid_query(Some(filter), SIMILARITY_ALIAS, 20);

    assert!(
        parse(&query).filter.is_some(),
        "the filter must survive parsing, or this test is vacuous"
    );

    let routed = route_query(&query).expect("the hybrid query must route");

    assert_eq!(routed.index_id, 5);
    assert_eq!(routed.query_vector, VECTOR);
    assert_eq!(routed.k, 20);
    assert!(routed.include_pending);
}

#[test]
fn include_pending_false_reaches_the_route_of_an_index_with_pending_writes() {
    let query = hybrid_query(None, SIMILARITY_ALIAS, 20).replace(
        "SIMILARITY(embedding: {",
        "SIMILARITY(embedding: {includePending: false, ",
    );

    let routed = route(
        &similarity_query(&parse(&query)),
        &vector_index_with(VectorIndexMaintenance::Deferred),
    )
    .expect("the graph-only query must route");

    assert!(!routed.include_pending);
}

/// A synchronous HNSW index keeps no pending writes, so a graph-only query
/// routes as the default does, collection fallback included.
#[test]
fn include_pending_false_changes_nothing_on_an_index_without_pending_writes() {
    let query = hybrid_query(None, SIMILARITY_ALIAS, 20).replace(
        "SIMILARITY(embedding: {",
        "SIMILARITY(embedding: {includePending: false, ",
    );

    let routed = route_query(&query).expect("the graph-only query must route");

    assert!(routed.include_pending);
}

/// The refusal follows the index the similarity's metric selects: a deferred
/// cosine index beside a synchronous dot one refuses an unrouted graph-only
/// cosine query, and one naming no metric, but not a dot query, whose index
/// keeps nothing pending.
#[test]
fn an_unrouted_graph_only_query_is_refused_by_the_index_of_its_metric() {
    let indexes = [
        index(5, DistanceMetric::Cosine, VectorIndexMaintenance::Deferred),
        index(6, DistanceMetric::Dot, VectorIndexMaintenance::Sync),
    ];
    let refused = |metric: &str| {
        let query = hybrid_query(None, BM25_ALIAS, 20).replace(
            "SIMILARITY(embedding: {",
            &format!("SIMILARITY(embedding: {{includePending: false, {metric}"),
        );
        refuse_unrouted_graph_only(&parse(&query), &indexes, false).is_err()
    };

    assert!(refused("metric: COSINE, "));
    assert!(refused(""));
    assert!(!refused("metric: DOT, "));
}

#[test]
fn a_routed_doc_id_graph_only_query_is_refused() {
    let query = hybrid_query(None, SIMILARITY_ALIAS, 20)
        .replace(
            "SIMILARITY(embedding: {",
            "SIMILARITY(embedding: {includePending: false, ",
        )
        .replace("Article(", r#"Article(docID: "bae-1","#);
    let select = parse(&query);
    assert!(select.doc_ids.is_some());
    let indexes = vector_index_with(VectorIndexMaintenance::Deferred);
    assert!(route(&similarity_query(&select), &indexes).is_ok());
    assert!(refuse_unrouted_graph_only(&select, &indexes, true).is_err());
}

#[test]
fn the_filter_does_not_change_the_route() {
    let filtered = route_query(&hybrid_query(
        Some(r#"{status: {_eq: "published"}}"#),
        SIMILARITY_ALIAS,
        20,
    ));
    let plain = route_query(&hybrid_query(None, SIMILARITY_ALIAS, 20));
    assert_eq!(filtered, plain);
}

#[test]
fn the_bm25_field_is_not_a_second_similarity() {
    let query = similarity_query(&parse(&hybrid_query(None, SIMILARITY_ALIAS, 20)));
    assert_eq!(
        query.similarities.len(),
        1,
        "BM25 must not be counted as a similarity: {:?}",
        query.similarities
    );
    assert_eq!(query.similarities[0].output_name, SIMILARITY_ALIAS);
    assert_eq!(query.similarities[0].target_field, "embedding");
}

#[test]
fn the_alias_ordering_resolves_to_the_bare_alias() {
    let query = similarity_query(&parse(&hybrid_query(None, SIMILARITY_ALIAS, 20)));
    let order = query.sole_order.expect("a sole order key");
    assert_eq!(order.field, SIMILARITY_ALIAS);
    assert!(order.descending);
}

#[test]
fn the_bm25_ranked_variant_does_not_route() {
    assert_eq!(
        route_query(&hybrid_query(None, BM25_ALIAS, 20)),
        Err(NotRouted::NotOrderedBySimilarity)
    );
}

#[test]
fn the_offset_is_added_to_k() {
    let query =
        hybrid_query(None, SIMILARITY_ALIAS, 20).replace("limit: 20", "limit: 20, offset: 5");
    assert_eq!(route_query(&query).expect("routes").k, 25);
}

#[test]
fn a_wrong_length_vector_is_refused() {
    let query = hybrid_query(None, SIMILARITY_ALIAS, 20).replace("0.3, 0.4", "0.3");
    assert_eq!(
        route_query(&query),
        Err(NotRouted::DimensionMismatch {
            expected: 4,
            actual: 3
        })
    );
}
