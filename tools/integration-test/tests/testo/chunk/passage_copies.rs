//! A page of passages shows each chunk once, with the copy the listing shows
//! (`defra.chunk.passage.copies`).

use integration_test::actions::Request;
use integration_test::m;
use integration_test::scenario::Text;
use serde_json::{json, Value};

use super::embed_support::{article_schema, model_embedded, paragraph};
use super::passage_support::SIM;
use super::rank_support::{body_about, score};
use super::replicate_concurrent::{connect, sync};
use super::replicate_encrypted::{
    add_encrypted_article, disconnect, hidden_copies_are_not_addressable, holds_db0_copy,
    pad_short_ids, read_chunk_ids, two_kms_nodes, PARAGRAPHS,
};
use super::support::{
    chunk_texts_are, eventually, on, update_article_on, without_default_node, CHUNKS,
};

/// The topics of the text both nodes write, nearest to rivers first.
const TOPICS: [&str; PARAGRAPHS] = ["rivers", "rivers and engines", "engines"];
const COUNTS: [[f64; 3]; PARAGRAPHS] = [[1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]];

#[test]
#[mantra_macros::req_test("defra.chunk.passage.copies")]
fn a_page_shows_each_chunk_once_with_the_copy_the_listing_shows() {
    let start = body_about(&["music"]);
    let shared = body_about(&TOPICS);
    let rows: Vec<Value> = (0..PARAGRAPHS)
        .map(|i| {
            json!({
                "_docID": m::same(format!("shown{i}").as_str()),
                "text": paragraph(i, TOPICS[i], i + 1 == PARAGRAPHS),
                "sim": score(COUNTS[i]),
            })
        })
        .collect();
    let order = "order: {_alias: {sim: DESC}}";
    let mut actions = vec![model_embedded(&[])];
    actions.extend(two_kms_nodes(article_schema(
        None,
        "dimensions: 3, flat: {metric: COSINE}",
        "",
        "",
    )));
    actions.extend([
        add_encrypted_article(&start),
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        eventually(chunk_texts_are(&[&start], Some("db1"))),
        disconnect(),
    ]);
    // db1 draws a short ID of its own, so the two nodes' keys differ.
    actions.extend(pad_short_ids());
    actions.extend([
        update_article_on("article", &shared, Some("db0")),
        update_article_on("article", &shared, Some("db1")),
        read_chunk_ids("chunk", "db0"),
        read_chunk_ids("own", "db1"),
        connect(),
        sync("Article", vec![Text::reference("article")], "db1"),
        sync(
            CHUNKS,
            (0..PARAGRAPHS)
                .map(|i| Text::reference(&format!("chunk{i}")))
                .collect(),
            "db1",
        ),
        holds_db0_copy(),
        hidden_copies_are_not_addressable(),
        Request {
            request: format!(
                "query {{
                    all: {CHUNKS}({order}) {{ _docID text {SIM} }}
                    page: {CHUNKS}({order}, limit: {PARAGRAPHS}) {{ _docID text {SIM} }}
                }}"
            )
            .into(),
            expected_data: json!({ "all": rows, "page": rows }),
            common: on(Some("db1")),
            ..Default::default()
        }
        .into(),
    ]);
    without_default_node(actions).execute();
}
