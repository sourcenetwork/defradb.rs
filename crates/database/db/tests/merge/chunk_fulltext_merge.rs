//! A merged edit of a chunked field re-indexes the peer's chunk full-text
//! postings: the passages it replaces stop scoring for the old words.

use std::sync::Arc;

use defra_core::merge::MergeOutcome;
use document::{Document, NormalValue};
use query::mutator::DocMutator;
use rapidhash::RapidHashMap;

use super::chunk_update_journal::{merge_outcome_in, node_with_sdl, Node, CHUNKS};

const SDL: &str = "type Article { body: String @chunk(maxChars: 64) @fulltext }";
const RIVERS: &str = "Paragraph 0 is about rivers and nothing else.";
const ENGINES: &str = "Paragraph 0 is about engines and nothing else.";

struct Writer {
    node: Node,
    mutator: db::AutoCommitMutator<storage::RegolithStore>,
}

impl Writer {
    async fn new() -> Self {
        let node = node_with_sdl(SDL).await;
        let mutator = db::AutoCommitMutator::new(Arc::clone(&node.db));
        Self { node, mutator }
    }

    fn article(&self, body: &str) -> Document {
        let articles = self.node.db.get_collection("Article").unwrap().unwrap();
        let mut article = Document::new(articles.schema_arc());
        article
            .set("body", NormalValue::String(body.into()))
            .unwrap();
        article
    }

    async fn create(&self, body: &str) -> query::mutator::CreateResult {
        self.mutator
            .create("Article", self.article(body))
            .await
            .unwrap()
    }

    async fn update(&self, doc_id: &document::DocID, body: &str) -> query::mutator::UpdateResult {
        let mut article = self.article(body);
        article.set_id(doc_id.clone());
        self.mutator
            .update(
                "Article",
                article,
                ["body".to_string()].into_iter().collect(),
            )
            .await
            .unwrap()
    }

    /// Merges a block of `collection_id` naming `doc_id` into `peer`.
    async fn merge_block(&self, peer: &Node, cid: &cid::Cid, doc_id: &str, collection_id: &str) {
        let outcome = merge_outcome_in(&self.node, peer, cid, doc_id, collection_id)
            .await
            .unwrap();
        assert!(
            outcome.is_merged()
                || matches!(&outcome, MergeOutcome::Skipped { reason, .. } if MergeOutcome::skip_reason_is_applied(reason)),
            "{outcome:?}"
        );
    }

    /// Merges `cid` of the parent `doc_id` into `peer`.
    async fn merge_parent(&self, peer: &Node, cid: &cid::Cid, doc_id: &document::DocID) {
        let articles = self.node.db.get_collection("Article").unwrap().unwrap();
        let outcome = merge_outcome_in(
            &self.node,
            peer,
            cid,
            &doc_id.to_string(),
            articles.collection_id(),
        )
        .await
        .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");
    }

    /// Merges a write's parent block and then each write it derived, as the
    /// replication of both collections delivers them.
    async fn merge_written(
        &self,
        peer: &Node,
        cid: &cid::Cid,
        doc_id: &document::DocID,
        derived: &[query::mutator::DerivedWrite],
    ) {
        self.merge_parent(peer, cid, doc_id).await;
        for write in derived {
            self.merge_block(
                peer,
                &write.commit_cid,
                &write.doc_id.to_string(),
                &write.collection_id,
            )
            .await;
        }
    }
}

/// The peer's chunk postings for `term`: doc short ID to BM25 score.
async fn postings(node: &Node, term: &str) -> RapidHashMap<u64, f64> {
    let chunks = node.chunks();
    let index_manager = db::index::IndexManager::from_collection(
        chunks.resolved_root_id(),
        chunks.schema(),
        chunks.crdts(),
    )
    .unwrap();
    let index = index_manager
        .get_index(&db::index::fulltext_index_name("text"))
        .and_then(|index| index.as_fulltext())
        .expect("the chunk collection's full-text index");
    let txn = node.db.new_txn(true).await.unwrap();
    let scored = index
        .search_scored(&txn.datastore().unwrap(), term)
        .await
        .unwrap();
    txn.force_discard().unwrap();
    scored
}

#[test]
fn a_merged_edit_leaves_no_postings_for_the_text_it_replaces() {
    workers::block_on(async {
        let writer = Writer::new().await;
        let peer = node_with_sdl(SDL).await;
        let made = writer.create(RIVERS).await;
        writer
            .merge_written(
                &peer,
                &made.commit_cid.unwrap(),
                &made.doc_id,
                &made.derived,
            )
            .await;

        let rivers = postings(&peer, "rivers").await;
        assert_eq!(rivers.len(), 1, "{rivers:?}");

        let edited = writer.update(&made.doc_id, ENGINES).await;
        writer
            .merge_written(
                &peer,
                &edited.commit_cid.unwrap(),
                &made.doc_id,
                &edited.derived,
            )
            .await;

        let stale = postings(&peer, "rivers").await;
        assert!(stale.is_empty(), "the peer still scores rivers: {stale:?}");
        let engines = postings(&peer, "engines").await;
        assert_eq!(engines.len(), 1, "{engines:?}");
    })
    .unwrap()
}

#[test]
fn a_peers_search_scores_the_new_text_alone() {
    workers::block_on(async {
        let writer = Writer::new().await;
        let peer = node_with_sdl(SDL).await;
        let made = writer.create(RIVERS).await;
        writer
            .merge_written(
                &peer,
                &made.commit_cid.unwrap(),
                &made.doc_id,
                &made.derived,
            )
            .await;
        let edited = writer.update(&made.doc_id, ENGINES).await;
        writer
            .merge_written(
                &peer,
                &edited.commit_cid.unwrap(),
                &made.doc_id,
                &edited.derived,
            )
            .await;

        let rows = peer
            .run(
                &format!(
                    r#"{{ {CHUNKS} {{ text score: BM25(query: "rivers", fields: ["text"]) }} }}"#
                ),
                None,
            )
            .await;
        let rows = rows[CHUNKS].as_array().unwrap();
        // The one passage the edit made is still listed, and it does not score.
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0]["text"], ENGINES);
        assert_eq!(rows[0]["score"], 0.0, "{rows:?}");

        // Keeping only the passages that score, as `chunk::fts_replicate` does
        // with `filter: {_alias: {score: {_gt: 0}}}`, finds none for the word the
        // edit replaced.
        let scored = peer
            .run(
                &format!(
                    r#"{{ {CHUNKS}(filter: {{_alias: {{score: {{_gt: 0}}}}}}) {{
                        text
                        score: BM25(query: "rivers", fields: ["text"])
                    }} }}"#
                ),
                None,
            )
            .await;
        assert_eq!(scored[CHUNKS], serde_json::json!([]), "{scored:?}");
    })
    .unwrap()
}

const TITLED_SDL: &str = "type Note { title: String @fulltext }";

/// The merge-path index update the chunk collection never needs: a plain
/// `@fulltext` field, whose value a merge replaces in place.
#[test]
fn a_merged_edit_of_a_fulltext_field_drops_the_postings_of_the_value_it_replaces() {
    workers::block_on(async {
        let node = node_with_sdl(TITLED_SDL).await;
        let peer = node_with_sdl(TITLED_SDL).await;
        let mutator = db::AutoCommitMutator::new(Arc::clone(&node.db));
        let notes = node.db.get_collection("Note").unwrap().unwrap();
        let mut note = Document::new(notes.schema_arc());
        note.set("title", NormalValue::String("rivers".into()))
            .unwrap();
        let made = mutator.create("Note", note).await.unwrap();
        let outcome = merge_outcome_in(
            &node,
            &peer,
            &made.commit_cid.unwrap(),
            &made.doc_id.to_string(),
            notes.collection_id(),
        )
        .await
        .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");

        let mut edit = Document::new(notes.schema_arc());
        edit.set("title", NormalValue::String("engines".into()))
            .unwrap();
        edit.set_id(made.doc_id.clone());
        let edited = mutator
            .update("Note", edit, ["title".to_string()].into_iter().collect())
            .await
            .unwrap();
        let outcome = merge_outcome_in(
            &node,
            &peer,
            &edited.commit_cid.unwrap(),
            &made.doc_id.to_string(),
            notes.collection_id(),
        )
        .await
        .unwrap();
        assert!(outcome.is_merged(), "{outcome:?}");

        let scores = note_postings(&peer, "rivers").await;
        assert!(
            scores.is_empty(),
            "the peer still scores rivers: {scores:?}"
        );
        let engines = note_postings(&peer, "engines").await;
        assert_eq!(engines.len(), 1, "{engines:?}");
    })
    .unwrap()
}

/// `node`'s `Note.title` postings for `term`.
async fn note_postings(node: &Node, term: &str) -> RapidHashMap<u64, f64> {
    let notes = node.db.get_collection("Note").unwrap().unwrap();
    let index_manager = db::index::IndexManager::from_collection(
        notes.resolved_root_id(),
        notes.schema(),
        notes.crdts(),
    )
    .unwrap();
    let index = index_manager
        .get_index(&db::index::fulltext_index_name("title"))
        .and_then(|index| index.as_fulltext())
        .expect("Note's full-text index");
    let txn = node.db.new_txn(true).await.unwrap();
    let scored = index
        .search_scored(&txn.datastore().unwrap(), term)
        .await
        .unwrap();
    txn.force_discard().unwrap();
    scored
}
