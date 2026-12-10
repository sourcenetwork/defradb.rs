//! A page of passages holds no chunk an app read check refuses
//! (`defra.chunk.passage.own_app`).

use integration_test::actions::{AddDoc, NewNode};
use serde_json::json;

use super::embed_support::{model_embedded, paragraph, vectors_written};
use super::passage_support::{add_exact_collection, passages};
use super::rank_support::{body_about, score};
use super::support::{on, without_default_node, CHUNKS};

const OPEN: &str = "open";
const NO_CHUNKS: &str = "noChunks";
const NO_ARTICLES: &str = "noArticles";

#[test]
#[mantra_macros::req_test("defra.chunk.passage.own_app")]
fn a_page_holds_no_chunk_the_app_refuses() {
    let mut actions = vec![model_embedded(&[])];
    for (name, refused) in [
        (OPEN, None),
        (NO_CHUNKS, Some(CHUNKS)),
        (NO_ARTICLES, Some("Article")),
    ] {
        actions.extend([
            NewNode {
                refuse_reads: refused.map(str::to_owned),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
            add_exact_collection(None, Some(name)),
            AddDoc {
                collection: "Article".into(),
                doc_map: Some(json!({ "title": "rivers", "body": body_about(&["rivers"]) })),
                common: on(Some(name)),
                ..Default::default()
            }
            .into(),
            vectors_written(Some(name)),
        ]);
    }
    let rivers = json!([{
        "text": paragraph(0, "rivers", true),
        "sim": score([1.0, 0.0, 0.0]),
    }]);
    for (name, rows) in [
        (OPEN, rivers),
        (NO_CHUNKS, json!([])),
        (NO_ARTICLES, json!([])),
    ] {
        let mut page = passages(", limit: 1", "text", rows);
        page.common = on(Some(name));
        actions.push(page.into());
    }
    without_default_node(actions).execute();
}
