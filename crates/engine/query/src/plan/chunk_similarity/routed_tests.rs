//! How the fallback scores each parent once the routed search gave up.

use defra_core::vector::Metric;
use document::{DocID, Document, NormalValue};
use rapidhash::{HashMapExt, RapidHashMap};
use schema::{CType, ChunkedField, CollectionBuilder, FieldDescription, FieldKind, ScalarKind};

use super::{scoring, Scoring};
use chunk_split::split::Cutters;

use crate::plan::chunk_parent::chunk_cutter;
use crate::plan::chunk_similarity::listed::{Held, Rest};
use crate::plan::chunk_similarity::search::Known;
use crate::plan::chunk_similarity::target::ChunkTarget;

fn target() -> ChunkTarget {
    let chunked = ChunkedField {
        field_name: "body".into(),
        max_chars: 64,
        overlap: 0,
        splitter_version: defra_core::DEFAULT_SPLITTER_VERSION,
        cutter: defra_core::DEFAULT_CUTTER.into(),
        cutter_version: defra_core::DEFAULT_CUTTER_VERSION,
        cutter_hash: None,
    };
    ChunkTarget {
        parent: "Article".into(),
        cutter: chunk_cutter(&chunked, &Cutters::default()).ok(),
        chunked,
        chunks: "Article__body_chunk".into(),
        source_index: None,
        vector_indexes: Vec::new(),
        field: "body_v".into(),
        vector: vec![1.0],
        metric: Metric::Cosine,
        app: None,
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

/// A list of the rest that names `chunks` as stored chunks of `parent`.
fn rest_of(parent: &Document, chunks: &[(String, u64)]) -> Rest {
    let mut rest = Rest::default();
    rest.chunks
        .insert(parent.id().unwrap().to_string(), chunks.to_vec());
    rest
}

fn scored(scoring: Scoring<'_>) -> Option<Option<f64>> {
    match scoring {
        Scoring::Scored(score) => Some(score),
        Scoring::Listed { .. } => None,
    }
}

/// How many chunks the text lists, and the chunks to read when they are known.
fn listed(scoring: Scoring<'_>) -> (usize, Option<Vec<(String, u64)>>) {
    let Scoring::Listed { listed, rest } = scoring else {
        panic!("the parent has chunks to read");
    };
    (listed.len(), rest.map(<[_]>::to_vec))
}

#[test]
fn a_returned_parent_outside_the_rest_scores_its_best_returned_chunk_unread() {
    let parent = article("A", BODY);
    let known = known(&parent, &[0.4, 0.9]);
    let rest = Rest::default();
    assert_eq!(
        scored(scoring(&known, &target(), Some(&rest), &parent)),
        Some(Some(0.9))
    );
}

#[test]
fn a_parent_outside_the_rest_that_was_never_returned_scores_null_unread() {
    let parent = article("A", BODY);
    let known = known(&article("B", BODY), &[0.9]);
    let rest = Rest::default();
    assert_eq!(
        scored(scoring(&known, &target(), Some(&rest), &parent)),
        Some(None)
    );
}

#[test]
fn a_parent_in_the_rest_reads_only_its_chunks_there() {
    let parent = article("A", BODY);
    let chunks = vec![("hash".to_string(), 7)];
    let rest = rest_of(&parent, &chunks);
    for known in [known(&parent, &[-0.9]), RapidHashMap::new()] {
        assert_eq!(
            listed(scoring(&known, &target(), Some(&rest), &parent)),
            (2, Some(chunks.clone()))
        );
    }
}

#[test]
fn without_a_list_of_the_rest_every_parent_reads_its_listed_chunks() {
    let parent = article("A", BODY);
    for known in [known(&parent, &[0.9]), known(&article("B", BODY), &[0.9])] {
        assert_eq!(listed(scoring(&known, &target(), None, &parent)), (2, None));
    }
}

#[test]
fn a_parent_the_search_could_not_use_reads_its_listed_chunks() {
    let parent = article("A", BODY);
    let mut rest = Rest::default();
    rest.refused.insert(parent.id().unwrap().to_string());
    assert_eq!(
        listed(scoring(
            &RapidHashMap::new(),
            &target(),
            Some(&rest),
            &parent
        )),
        (2, None)
    );
}

#[test]
fn a_parent_whose_text_changed_since_the_search_is_read_again() {
    let known = known(&article("A", BODY), &[0.9]);
    let parent = article("A", "This paragraph is about engines and nothing else.");
    let rest = Rest::default();
    assert_eq!(
        listed(scoring(&known, &target(), Some(&rest), &parent)),
        (1, None)
    );
}
