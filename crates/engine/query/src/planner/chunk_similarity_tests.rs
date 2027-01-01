//! An app read validator keeps a chunked similarity off the chunk index, as ACP does.

use std::sync::Arc;

use async_trait::async_trait;
use document::Document;
use schema::CollectionVersion;

use crate::access_hooks::{ReadRequest, ReadValidator};
use crate::doc_stream::DocStream;
use crate::error::Result;
use crate::fetcher::{DocFetcher, FetchByIdsResult};
use crate::planner::Planner;

const SDL: &str = r#"type Article {
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m") @index(vector: {dimensions: 3})
}"#;

const RANKING: &str = r#"query { Article(order: {_alias: {sim: DESC}}, limit: 2) {
    sim: SIMILARITY(body_v: {vector: [1, 0, 0]})
} }"#;

/// A fetcher that can search vectors; planning never reads through it.
struct VectorFetcher;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocFetcher for VectorFetcher {
    async fn get_all(&self, _: &str) -> Result<Vec<Document>> {
        unreachable!("planning reads nothing")
    }

    async fn stream_by_doc_short_ids(
        &self,
        _: &str,
        _: &[u64],
        _: bool,
    ) -> Result<Box<dyn DocStream>> {
        unreachable!("planning reads nothing")
    }

    async fn stream_all_with_deleted(&self, _: &str, _: bool) -> Result<Box<dyn DocStream>> {
        unreachable!("planning reads nothing")
    }

    async fn get_by_ids(&self, _: &str, _: &[String]) -> Result<FetchByIdsResult> {
        unreachable!("planning reads nothing")
    }

    async fn get_by_field_value(&self, _: &str, _: &str, _: &str) -> Result<Vec<Document>> {
        unreachable!("planning reads nothing")
    }

    fn supports_vector_search(&self) -> bool {
        true
    }
}

/// An app read validator that governs one collection.
struct Governs(&'static str);

#[async_trait]
impl ReadValidator for Governs {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == self.0
    }

    async fn may_read(&self, _: &ReadRequest<'_>) -> crate::Result<bool> {
        Ok(true)
    }
}

/// The `VECTOR_INDEX_UNUSED` reasons planning the ranking gives.
fn unused_reasons(planner: Planner) -> Vec<String> {
    let select = &crate::parse_query(RANKING).unwrap()[0];
    planner
        .plan_with_index_info(select)
        .unwrap()
        .warnings
        .iter()
        .filter_map(|warning| {
            warning
                .detail
                .as_ref()?
                .get("reason")?
                .as_str()
                .map(String::from)
        })
        .collect()
}

/// The node kinds of the plan for `query`, from the top down.
fn plan_kinds(planner: Planner, query: &str) -> Vec<&'static str> {
    let select = &crate::parse_query(query).unwrap()[0];
    let result = planner.plan_with_index_info(select).unwrap();
    let mut kinds = Vec::new();
    let mut node: Option<&dyn crate::planner::PlanNode> = Some(result.plan.as_ref());
    while let Some(current) = node {
        kinds.push(current.kind());
        node = current.source();
    }
    kinds
}

fn planner() -> Planner {
    Planner::new(crate::parse_sdl(SDL).unwrap()).with_fetcher(Arc::new(VectorFetcher))
}

#[test]
fn a_ranking_without_read_rules_routes_through_the_chunk_index() {
    assert!(unused_reasons(planner()).is_empty());
    assert!(!plan_kinds(planner(), RANKING).contains(&"similarityNode"));
}

#[test]
fn a_ranking_narrowed_by_doc_ids_scores_the_chunks_of_its_documents() {
    let query = r#"query { Article(docID: "bae-1", order: {_alias: {sim: DESC}}, limit: 2) {
        sim: SIMILARITY(body_v: {vector: [1, 0, 0]})
    } }"#;
    assert!(plan_kinds(planner(), query).contains(&"similarityNode"));
}

#[test]
fn an_app_read_validator_keeps_the_ranking_off_the_chunk_index() {
    let governed = || planner().with_read_validator(Some(Arc::new(Governs("Article"))));
    assert_eq!(unused_reasons(governed()), vec!["filter".to_string()]);
    assert!(plan_kinds(governed(), RANKING).contains(&"similarityNode"));
}

#[test]
fn the_chunk_collections_own_app_validator_keeps_the_ranking_off_the_chunk_index() {
    let planner = planner().with_read_validator(Some(Arc::new(Governs("Article__body_chunk"))));
    assert_eq!(unused_reasons(planner), vec!["filter".to_string()]);
}

/// The same schema, with the chunk index a graph-only query can be refused for.
const DISKANN_SDL: &str = r#"type Article {
    title: String
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m")
        @index(vector: {dimensions: 3, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
}"#;

/// The query whose `GROUP` holds a graph-only similarity on the chunk embedding.
const GROUPED_GRAPH_ONLY: &str = r#"query { Article(groupBy: [title], limit: 2) {
    title
    GROUP(limit: 2, order: {_alias: {score: DESC}}) {
        score: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false})
    }
} }"#;

fn diskann_planner() -> Planner {
    Planner::new(crate::parse_sdl(DISKANN_SDL).unwrap()).with_fetcher(Arc::new(VectorFetcher))
}

/// A `GROUP`'s similarity reads the parent's chunk index, so it is refused the same way.
#[test]
fn a_graph_only_similarity_inside_a_group_is_refused() {
    let select = &crate::parse_query(GROUPED_GRAPH_ONLY).unwrap()[0];
    let Err(error) = diskann_planner().plan_with_index_info(select) else {
        panic!("a graph-only similarity in a GROUP is refused");
    };
    assert!(
        error.to_string().contains("includePending: false"),
        "{error}"
    );
}

/// A parent with a one-to-many relation to the collection carrying the index.
const PARENT_SDL: &str = r#"type User {
    name: String
    books: [Book]
}

type Book {
    name: String
    author: User
    vector: [Float32!] @index(vector: {dimensions: 2, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
}"#;

/// A child's graph-only similarity on a relation the parent reaches.
const CHILD_GRAPH_ONLY: &str = r#"query { User {
    name
    books(order: {_alias: {sim: DESC}}, limit: 1) {
        name sim: SIMILARITY(vector: {vector: [1, 0], includePending: false})
    }
} }"#;

fn child_planner(governed: Option<&'static str>) -> Planner {
    let planner =
        Planner::new(crate::parse_sdl(PARENT_SDL).unwrap()).with_fetcher(Arc::new(VectorFetcher));
    match governed {
        Some(collection) => planner.with_read_validator(Some(Arc::new(Governs(collection)))),
        None => planner,
    }
}

#[test]
fn a_child_similarity_without_read_rules_routes_through_the_childs_index() {
    let select = &crate::parse_query(CHILD_GRAPH_ONLY).unwrap()[0];
    let result = child_planner(None).plan_with_index_info(select);
    assert!(result.is_ok(), "{:?}", result.err());
}

/// Routing a child through its vector index would hide the child's own read
/// validator, so the child stays unrouted and is refused.
#[test]
fn a_child_under_an_app_read_validator_is_refused() {
    let select = &crate::parse_query(CHILD_GRAPH_ONLY).unwrap()[0];
    let Err(error) = child_planner(Some("Book")).plan_with_index_info(select) else {
        panic!("a graph-only child under a read validator is refused");
    };
    assert!(
        error.to_string().contains("includePending: false"),
        "{error}"
    );
}

/// A parent's index and a chunk's index may share a name, since each collection
/// checks only its own: the chunk index still refuses a graph-only docID query.
const SHARED_NAME_SDL: &str = r#"type Article {
    title: String @index(name: "shared")
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m")
        @index(name: "shared", vector: {dimensions: 3, diskann: {metric: COSINE, R: 8, lBuild: 8, lSearch: 8, m: 1}})
}"#;

#[test]
fn a_chunk_index_named_like_its_parents_still_refuses_a_graph_only_query() {
    let planner = Planner::new(crate::parse_sdl(SHARED_NAME_SDL).unwrap())
        .with_fetcher(Arc::new(VectorFetcher));
    let query = r#"query { Article(docID: "bae-1", order: {_alias: {sim: DESC}}, limit: 2) {
        sim: SIMILARITY(body_v: {vector: [1, 0, 0], includePending: false})
    } }"#;
    let select = &crate::parse_query(query).unwrap()[0];
    let Err(error) = planner.plan_with_index_info(select) else {
        panic!("the chunk index refuses a graph-only docID query");
    };
    assert!(
        error.to_string().contains("includePending: false"),
        "{error}"
    );
}
