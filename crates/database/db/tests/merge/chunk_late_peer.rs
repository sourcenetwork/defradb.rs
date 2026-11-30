//! A peer that merges two concurrent edits one after the other, after the
//! winner's chunks reached it, holds the same chunks as the writers.

use std::sync::Arc;

use document::{DocID, Document, NormalValue};
use query::mutator::DocMutator;

use super::chunk_update_journal::{merge_outcome_in, node_with_policy, Node, CHUNKS};

fn text(topics: &[&str]) -> String {
    let paragraphs: Vec<String> = topics
        .iter()
        .enumerate()
        .map(|(i, topic)| format!("Paragraph {i} is about {topic} and nothing else."))
        .collect();
    format!("# Reading a tide table\n\n{}", paragraphs.join("\n\n"))
}

fn article(node: &Node, body: &str, doc_id: Option<&DocID>) -> Document {
    let articles = node.db.get_collection("Article").unwrap().unwrap();
    let mut doc = Document::new(articles.schema_arc());
    doc.set("body", NormalValue::String(body.into())).unwrap();
    if let Some(doc_id) = doc_id {
        doc.set_id(doc_id.clone());
    }
    doc
}

async fn update(node: &Node, doc_id: &DocID, body: &str) -> cid::Cid {
    db::AutoCommitMutator::new(Arc::clone(&node.db))
        .update(
            "Article",
            article(node, body, Some(doc_id)),
            ["body".to_string()].into_iter().collect(),
        )
        .await
        .unwrap()
        .commit_cid
        .unwrap()
}

async fn merge_into(from: &Node, to: &Node, cid: &cid::Cid, doc_id: &str, collection: &str) {
    let collection_id = from
        .db
        .get_collection(collection)
        .unwrap()
        .unwrap()
        .collection_id()
        .to_string();
    let outcome = merge_outcome_in(from, to, cid, doc_id, &collection_id)
        .await
        .unwrap();
    assert!(outcome.is_merged(), "{outcome:?}");
}

/// The chunks `node` holds, as (DocID, text, sourceCID), sorted.
async fn chunks(node: &Node) -> Vec<(String, String, String)> {
    let data = node
        .run(&format!("{{ {CHUNKS} {{ _docID text sourceCID }} }}"), None)
        .await;
    let mut rows: Vec<_> = data[CHUNKS]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| {
            let field = |name: &str| row[name].as_str().unwrap().to_string();
            (field("_docID"), field("text"), field("sourceCID"))
        })
        .collect();
    rows.sort();
    rows
}

async fn body(node: &Node) -> String {
    let data = node.run("{ Article { body } }", None).await;
    data["Article"][0]["body"].as_str().unwrap().to_string()
}

async fn composite(node: &Node, doc_id: &str) -> cid::Cid {
    let data = node
        .run(&format!(r#"{{ _commits(docID: "{doc_id}", filter: {{fieldName: {{_eq: "_C"}}}}) {{ cid }} }}"#), None)
        .await;
    data["_commits"][0]["cid"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap()
}

#[test]
fn a_late_peer_keeps_the_winners_chunks_it_got_early() {
    workers::block_on(async {
        let north_writer = node_with_policy(false).await;
        let south_writer = node_with_policy(false).await;
        let late = node_with_policy(false).await;
        let start = text(&["tides", "moons", "charts"]);
        let made = db::AutoCommitMutator::new(Arc::clone(&north_writer.db))
            .create("Article", article(&north_writer, &start, None))
            .await
            .unwrap();
        let parent = made.doc_id.to_string();
        let genesis = made.commit_cid.unwrap();
        merge_into(&north_writer, &south_writer, &genesis, &parent, "Article").await;

        let north = update(
            &north_writer,
            &made.doc_id,
            &text(&["tides", "winds", "charts"]),
        )
        .await;
        let south = update(
            &south_writer,
            &made.doc_id,
            &text(&["tides", "moons", "maps"]),
        )
        .await;
        merge_into(&south_writer, &north_writer, &south, &parent, "Article").await;
        merge_into(&north_writer, &south_writer, &north, &parent, "Article").await;
        let merged = chunks(&north_writer).await;
        assert_eq!(merged, chunks(&south_writer).await);
        let winning_body = body(&north_writer).await;
        let (winner, winner_writer, loser, loser_writer) = if winning_body.contains("winds") {
            (north, &north_writer, south, &south_writer)
        } else {
            (south, &south_writer, north, &north_writer)
        };
        // Two heads: every chunk names the winning edit's commit.
        assert!(merged.iter().all(|(_, _, source)| *source == merged[0].2));

        // The late peer gets the start, then the winner's chunks, then each edit alone.
        merge_into(&north_writer, &late, &genesis, &parent, "Article").await;
        for (chunk_id, _, _) in &merged {
            let created = composite(&north_writer, chunk_id).await;
            merge_into(&north_writer, &late, &created, chunk_id, CHUNKS).await;
        }
        merge_into(winner_writer, &late, &winner, &parent, "Article").await;
        merge_into(loser_writer, &late, &loser, &parent, "Article").await;

        assert_eq!(body(&late).await, winning_body);
        assert_eq!(chunks(&late).await, merged);
    })
    .unwrap()
}
