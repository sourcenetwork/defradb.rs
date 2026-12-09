//! A peer searches the passages it is sent (`defra.chunk.fts.replicate`).

use integration_test::actions::Actions;
use serde_json::json;

use super::embed_support::paragraph;
use super::fts_support::{add_article_captured_on, indexed_schema, passages_matching_on, scoring};
use super::support::{
    eventually, replicated_pair_with, update_article_on, without_default_node, CHUNKS,
};

/// The arguments that keep only the passages scoring above zero.
const SCORING: &str = "filter: {_alias: {score: {_gt: 0}}}";

#[test]
#[mantra_macros::req_test("defra.chunk.fts.replicate")]
fn a_peers_passages_are_searchable() {
    let mut actions: Vec<Actions> = replicated_pair_with(indexed_schema(), &["Article", CHUNKS]);
    actions.extend([
        add_article_captured_on(&paragraph(0, "rivers", true), "article", Some("db0")),
        eventually(passages_matching_on(
            "",
            "rivers",
            json!([scoring(0, "rivers", true)]),
            Some("db1"),
        )),
        update_article_on("article", &paragraph(0, "engines", true), Some("db0")),
        // The postings of the text the edit replaced are gone: the new text
        // still reaches the peer, so a passage is there, but no passage scores
        // the word the edit removed.
        eventually(passages_matching_on(
            SCORING,
            "rivers",
            json!([]),
            Some("db1"),
        )),
        eventually(passages_matching_on(
            "",
            "engines",
            json!([scoring(0, "engines", true)]),
            Some("db1"),
        )),
    ]);
    without_default_node(actions).execute();
}
