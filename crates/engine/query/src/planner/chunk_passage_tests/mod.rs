//! Passage search: the chunk collection's own vector index fills a page
//! (`defra.chunk.passage`).

mod exhaustive;
mod library;
mod page;
mod route;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use regolith::sync::Atom;
use schema::CollectionVersion;
use serde_json::Value as JsonValue;

use crate::access_hooks::{ReadRequest, ReadValidator};
use crate::error::Result;
use crate::planner::Planner;

use library::Library;

/// An exact index whose metric keeps the test vectors' scores whole.
const SDL: &str = r#"type Article {
    body: String @chunk(maxChars: 64)
    body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m") @index(vector: {dimensions: 2, flat: {metric: DOT}})
}"#;

/// The document and the score of one row.
type Row = (String, Option<f64>);

/// What a passage search answered.
#[derive(Debug)]
struct Answer {
    rows: Vec<Row>,
    /// The `VECTOR_INDEX_UNUSED` reasons.
    reasons: Vec<String>,
    /// The scan's execute explain.
    scan: JsonValue,
}

/// The passages nearest to `[1, 0]` under `arguments`.
fn passages(arguments: &str) -> String {
    format!(
        "query {{ Article__body_chunk(order: {{_alias: {{sim: DESC}}}}{arguments}) {{
            _docID sim: SIMILARITY(body_v: {{vector: [1, 0]}})
        }} }}"
    )
}

/// An app read validator that refuses the documents of `refused`, and counts
/// its answers and how many it has under way.
#[derive(Default)]
struct Validator {
    collection: &'static str,
    refused: Vec<String>,
    /// Makes every answer wait a turn, so answers asked for together overlap.
    waits: bool,
    asked: Atom<Vec<String>>,
    active: AtomicUsize,
    most_active: AtomicUsize,
}

impl Validator {
    fn refusing(collection: &'static str, refused: Vec<String>) -> Arc<Self> {
        Arc::new(Self {
            collection,
            refused,
            ..Default::default()
        })
    }
}

#[async_trait]
impl ReadValidator for Validator {
    fn governs(&self, collection: &CollectionVersion) -> bool {
        collection.name == self.collection
    }

    async fn may_read(&self, request: &ReadRequest<'_>) -> std::result::Result<bool, String> {
        self.asked.rcu(|asked| {
            let mut asked = asked.clone();
            asked.push(request.doc_id.to_string());
            asked
        });
        let active = self.active.fetch_add(1, Ordering::Relaxed) + 1;
        self.most_active.fetch_max(active, Ordering::Relaxed);
        if self.waits {
            workers::yield_now().await;
        }
        self.active.fetch_sub(1, Ordering::Relaxed);
        Ok(!self.refused.iter().any(|id| id == request.doc_id))
    }
}

fn planner(library: &Arc<Library>, validator: Option<Arc<Validator>>) -> Planner {
    Planner::new(crate::parse_sdl(SDL).unwrap())
        .with_fetcher(library.clone())
        .with_read_validator(validator.map(|validator| validator as Arc<dyn ReadValidator>))
}

async fn run(
    library: &Arc<Library>,
    validator: Option<Arc<Validator>>,
    query: &str,
) -> Result<Answer> {
    let select = &crate::parse_query(query).unwrap()[0];
    let mut planned = planner(library, validator).plan_with_index_info(select)?;
    let plan = planned.plan.as_mut();
    let mut rows = Vec::new();
    let read: Result<()> = async {
        plan.init().await?;
        plan.start().await?;
        while plan.next().await? {
            let row = plan.value();
            let sim = plan
                .document_map()
                .try_find_index_from_render_key("sim")
                .and_then(|index| row.get(index))
                .and_then(JsonValue::as_f64);
            rows.push((row.doc_id().unwrap().to_string(), sim));
        }
        Ok(())
    }
    .await;
    let closed = plan.close().await;
    read?;
    closed?;
    let mut scan = JsonValue::Null;
    find_scan(&plan.explain_execute(), &mut scan);
    Ok(Answer {
        rows,
        reasons: planned
            .warnings
            .iter()
            .filter_map(|warning| warning.detail.as_ref()?.get("reason")?.as_str())
            .map(String::from)
            .collect(),
        scan,
    })
}

fn find_scan(explained: &JsonValue, scan: &mut JsonValue) {
    let Some(object) = explained.as_object() else {
        return;
    };
    match object.get("scanNode") {
        Some(found) => *scan = found.clone(),
        None => object.values().for_each(|child| find_scan(child, scan)),
    }
}

/// [`run`] on a worker of its own.
fn answer(library: &Arc<Library>, validator: Option<Arc<Validator>>, query: &str) -> Answer {
    let (library, query) = (library.clone(), query.to_string());
    workers::block_on(async move { run(&library, validator, &query).await.unwrap() }).unwrap()
}

/// The documents of the rows, by short ID.
fn short_ids(answer: &Answer) -> Vec<usize> {
    answer
        .rows
        .iter()
        .map(|(id, _)| (0..).find(|n| Library::chunk_id(*n) == *id).unwrap())
        .collect()
}
