use db::chunk::guard::{check_chunk_merge, check_vector_delta, ChunkMergeError};
use db::chunk::hash::text_hash;
use document::{Document, NormalValue};

fn chunks() -> schema::CollectionVersion {
    query::parse_sdl("type Article { body: String @chunk }")
        .unwrap()
        .into_iter()
        .find(|c| c.name == "Article__body_chunk")
        .expect("chunk collection")
}

fn chunk(parent: &str, text: &str, hash: &str) -> Document {
    let mut doc = Document::new(chunks());
    doc.set("_sourceID", NormalValue::String(parent.into()))
        .unwrap();
    doc.set("text", NormalValue::String(text.into())).unwrap();
    doc.set("hash", NormalValue::String(hash.into())).unwrap();
    doc
}

#[test]
fn a_chunk_whose_hash_is_its_text_is_accepted() {
    let text = "Some text.";
    assert!(check_chunk_merge(None, &chunk("bae-p", text, &text_hash(text)), false).is_ok());
}

#[test]
fn a_chunk_claiming_another_texts_hash_is_refused() {
    let planted = chunk("bae-p", "garbage", &text_hash("Some text."));
    assert!(matches!(
        check_chunk_merge(None, &planted, false),
        Err(db::Error::ChunkMerge(ChunkMergeError::HashMismatch))
    ));
}

#[test]
fn a_chunk_cannot_change_after_its_create() {
    let text = "Some text.";
    let old = chunk("bae-p", text, &text_hash(text));
    let changes = [
        chunk("bae-p", "Other.", &text_hash("Other.")),
        chunk("bae-q", text, &text_hash(text)),
        chunk("bae-p", "Other.", &text_hash(text)),
        chunk("bae-p", text, &text_hash("Other.")),
    ];
    for changed in changes {
        assert!(matches!(
            check_chunk_merge(Some(&old), &changed, false),
            Err(db::Error::ChunkMerge(ChunkMergeError::Changed(_)))
        ));
    }
    assert!(check_chunk_merge(Some(&old), &old.clone(), false).is_ok());
}

#[test]
fn a_merge_cannot_fill_in_a_fixed_field_the_stored_chunk_lacks() {
    let text = "Some text.";
    let mut old = Document::new(chunks());
    old.set("text", NormalValue::String(text.into())).unwrap();
    old.set("hash", NormalValue::String(text_hash(text)))
        .unwrap();
    assert!(matches!(
        check_chunk_merge(Some(&old), &chunk("bae-p", text, &text_hash(text)), false),
        Err(db::Error::ChunkMerge(ChunkMergeError::Changed(field))) if field == "_sourceID"
    ));
}

#[test]
fn an_encrypted_chunk_this_node_cannot_read_is_not_hash_checked_here() {
    let mut doc = Document::new(chunks());
    doc.set("_sourceID", NormalValue::String("bae-p".into()))
        .unwrap();
    assert!(check_chunk_merge(None, &doc, true).is_ok());
    assert!(matches!(
        check_chunk_merge(None, &doc, false),
        Err(db::Error::ChunkMerge(ChunkMergeError::NotText))
    ));
}

#[test]
fn a_chunk_whose_text_or_hash_is_not_a_string_is_refused() {
    let text = "Some text.";
    let values = [
        (
            Some(NormalValue::Null),
            Some(NormalValue::String(text_hash(text))),
        ),
        (
            Some(NormalValue::String(text.into())),
            Some(NormalValue::Null),
        ),
        (
            Some(NormalValue::Bytes(vec![1, 2, 3])),
            Some(NormalValue::Bytes(vec![4, 5, 6])),
        ),
        (Some(NormalValue::String(text.into())), None),
        (None, Some(NormalValue::String(text_hash(text)))),
    ];
    for (text_value, hash_value) in values {
        let mut doc = Document::new(chunks());
        doc.set("_sourceID", NormalValue::String("bae-p".into()))
            .unwrap();
        if let Some(value) = text_value {
            doc.set_unchecked("text".into(), value);
        }
        if let Some(value) = hash_value {
            doc.set_unchecked("hash".into(), value);
        }
        for encrypted in [false, true] {
            assert!(matches!(
                check_chunk_merge(None, &doc, encrypted),
                Err(db::Error::ChunkMerge(ChunkMergeError::NotText))
            ));
        }
    }
}

fn embedded_chunks() -> schema::CollectionVersion {
    query::parse_sdl(
        r#"type Article { body: String @chunk body_v: [Float32!] @embedding(fields: ["body"]) }"#,
    )
    .unwrap()
    .into_iter()
    .find(|c| c.name == "Article__body_chunk")
    .expect("chunk collection")
}

fn embedded_chunk(vector: Option<NormalValue>) -> Document {
    let text = "Some text.";
    let mut doc = Document::new(embedded_chunks());
    doc.set("_sourceID", NormalValue::String("bae-p".into()))
        .unwrap();
    doc.set("text", NormalValue::String(text.into())).unwrap();
    doc.set("hash", NormalValue::String(text_hash(text)))
        .unwrap();
    if let Some(vector) = vector {
        doc.set_unchecked("body_v".into(), vector);
    }
    doc
}

#[test]
fn a_chunk_may_arrive_before_its_vector() {
    for vector in [None, Some(NormalValue::Null)] {
        assert!(check_chunk_merge(None, &embedded_chunk(vector), false).is_ok());
    }
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.deferred.peer_order")]
fn a_merged_chunk_takes_a_vector_and_no_other_change() {
    let vector = |v: f64| Some(NormalValue::Float64Array(vec![v]));
    let cases = [
        (None, vector(1.0)),
        (Some(NormalValue::Null), vector(1.0)),
        (vector(1.0), vector(2.0)),
    ];
    for (old, merged) in cases {
        let old = embedded_chunk(old);
        assert!(check_chunk_merge(Some(&old), &embedded_chunk(merged.clone()), false).is_ok());
        let mut moved = embedded_chunk(merged.clone());
        moved
            .set("_sourceID", NormalValue::String("bae-q".into()))
            .unwrap();
        assert!(matches!(
            check_chunk_merge(Some(&old), &moved, false),
            Err(db::Error::ChunkMerge(ChunkMergeError::Changed(field))) if field == "_sourceID"
        ));
        let mut recut = embedded_chunk(merged);
        recut
            .set("sourceCID", NormalValue::String("bafy".into()))
            .unwrap();
        assert!(matches!(
            check_chunk_merge(Some(&old), &recut, false),
            Err(db::Error::ChunkMerge(ChunkMergeError::Changed(field))) if field == "sourceCID"
        ));
    }
}

#[test]
fn a_vector_delta_may_replace_the_chunks_whatever_its_writer() {
    let vector = |v: f64| Some(NormalValue::Float64Array(vec![v]));
    let old = embedded_chunk(vector(1.0));
    assert!(check_chunk_merge(Some(&old), &embedded_chunk(vector(2.0)), false).is_ok());
    let mut moved = embedded_chunk(vector(2.0));
    moved
        .set("_sourceID", NormalValue::String("bae-q".into()))
        .unwrap();
    assert!(matches!(
        check_chunk_merge(Some(&old), &moved, false),
        Err(db::Error::ChunkMerge(ChunkMergeError::Changed(field))) if field == "_sourceID"
    ));
}

#[test]
fn a_chunk_with_non_float_vector_is_refused() {
    // The delta decides, so this is where a value that is no vector is refused.
    let chunks = embedded_chunks();
    for bogus in [
        NormalValue::Null,
        NormalValue::String("not a vector".into()),
        NormalValue::Int(42),
        NormalValue::Float64Array(Vec::new()),
        NormalValue::Float64Array(vec![f64::NAN]),
    ] {
        assert!(matches!(
            check_vector_delta(&chunks, "body_v", &bogus),
            Err(db::Error::ChunkMerge(ChunkMergeError::NotVector { field, .. })) if field == "body_v"
        ));
    }
}
