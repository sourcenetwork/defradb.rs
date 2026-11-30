//! How the fallback scores each parent once the routed search gave up.

use chunk_split::split::ChunkConfig;
use defra_core::vector::Metric;
use document::{DocID, Document, NormalValue};
use rapidhash::{HashMapExt, RapidHashMap};
use schema::{CType, ChunkedField, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

use super::{scoring, Scoring};
use crate::plan::chunk_similarity::listed::Held;
use crate::plan::chunk_similarity::search::Known;
use crate::plan::chunk_similarity::target::ChunkTarget;

fn target() -> ChunkTarget {
    ChunkTarget {
        parent: "Article".into(),
        chunked: ChunkedField {
            field_name: "body".into(),
            max_chars: 64,
            overlap: 0,
            splitter_version: defra_core::DEFAULT_SPLITTER_VERSION,
        },
        chunks: "Article__body_chunk".into(),
        source_index: None,
        vector_indexes: Vec::new(),
        field: "body_v".into(),
        vector: vec![1.0],
        metric: Metric::Cosine,
        app: None,
        splitter: ChunkConfig::new(defra_core::DEFAULT_SPLITTER_VERSION, 64, 0).ok(),
    }
}

fn article(name: &str, body: &str) -> Document {
    let collection = CollectionBuilder::new("Article", "bafytest")
        .field(FieldDescription::new(
            "0",
            "body",
            FieldKind::Scalar(ScalarKind::None),
            CType::LwwRegister,
        ))
        .build();
    let mut doc = Document::with_id(DocID::new_v0_from_seed(name), collection);
    doc.set("body", NormalValue::String(body.into())).unwrap();
    doc
}

const BODY: &str =
    "This paragraph is about rivers and nothing else.\n\nThis paragraph is about music and nothing else.";

/// What the search learned about `parent`: its text's hashes, and the scores the index returned.
fn known(parent: &Document, returned: &[f64]) -> RapidHashMap<String, Known> {
    let listed = target().listed(parent).unwrap();
    let mut held = RapidHashMap::new();
    for (hash, score) in listed.iter().zip(returned) {
        held.insert(hash.clone(), Held::new(*score));
    }
    let mut known = RapidHashMap::new();
    known.insert(
        parent.id().unwrap().to_string(),
        Known {
            parent: parent.clone(),
            listed,
            held,
        },
    );
    known
}

fn scored(scoring: Scoring<'_>) -> Option<Option<f64>> {
    match scoring {
        Scoring::Scored(score) => Some(score),
        Scoring::Listed(_) => None,
    }
}

#[test]
fn once_the_index_read_all_a_returned_parent_scores_its_best_returned_chunk() {
    let parent = article("A", BODY);
    let known = known(&parent, &[0.4, 0.9]);
    assert_eq!(
        scored(scoring(&known, &target(), true, &parent)),
        Some(Some(0.9))
    );
}

#[test]
fn once_the_index_read_all_a_parent_it_never_returned_scores_null_unread() {
    let parent = article("A", BODY);
    let known = known(&article("B", BODY), &[0.9]);
    assert_eq!(
        scored(scoring(&known, &target(), true, &parent)),
        Some(None)
    );
}

#[test]
fn after_a_budget_give_up_a_returned_parent_reads_its_listed_chunks() {
    let parent = article("A", BODY);
    let known = known(&parent, &[0.9]);
    let Scoring::Listed(listed) = scoring(&known, &target(), false, &parent) else {
        panic!("the index holds more, so the parent is read");
    };
    assert_eq!(listed.len(), 2);
}

#[test]
fn after_a_budget_give_up_a_parent_never_returned_reads_its_listed_chunks() {
    let parent = article("A", BODY);
    let known = known(&article("B", BODY), &[0.9]);
    let Scoring::Listed(listed) = scoring(&known, &target(), false, &parent) else {
        panic!("the index holds more, so the parent is read");
    };
    assert_eq!(listed.len(), 2);
}

#[test]
fn a_parent_whose_text_changed_since_the_search_is_read_again() {
    let searched = article("A", BODY);
    let known = known(&searched, &[0.9]);
    let parent = article("A", "This paragraph is about engines and nothing else.");
    let Scoring::Listed(listed) = scoring(&known, &target(), true, &parent) else {
        panic!("the search cut another text");
    };
    assert_eq!(listed.len(), 1);
}
