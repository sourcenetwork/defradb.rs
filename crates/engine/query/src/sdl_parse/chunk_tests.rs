use super::super::parser::{parse_sdl, parse_sdl_with_known_collections};
use rapidhash::RapidHashMap;
use schema::{FieldKind, CHUNK_SOURCE_ID_FIELD};

const SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk
    }
"#;

#[test]
fn chunk_generates_a_collection_after_its_parent() {
    let collections = parse_sdl(SDL).unwrap();
    let names: Vec<&str> = collections.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["Article", "Article__body_chunk"]);
}

#[test]
fn chunk_collection_has_source_text_and_hash() {
    let collections = parse_sdl(SDL).unwrap();
    let (article, chunk) = (&collections[0], &collections[1]);
    let names: Vec<&str> = chunk.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(
        names,
        vec!["_docID", "_sourceID", "hash", "source", "sourceCID", "text"]
    );
    assert_eq!(
        chunk.field_by_name("text").unwrap().kind,
        FieldKind::string()
    );
    let source = chunk.field_by_name("source").unwrap();
    assert!(source.is_primary);
    assert_eq!(
        source.kind,
        FieldKind::relation(article.collection_id.clone(), false)
    );
    assert_eq!(chunk.indexes.len(), 1);
    let indexed: Vec<&str> = chunk.indexes[0]
        .fields
        .iter()
        .map(|f| f.name.as_str())
        .collect();
    assert_eq!(indexed, vec![CHUNK_SOURCE_ID_FIELD, "hash", "sourceCID"]);
    let source_of = chunk.chunk_of.as_ref().unwrap();
    assert_eq!(source_of.collection, "Article");
    assert_eq!(source_of.field_name, "body");
    assert!(chunk.policy.is_none());
}

#[test]
fn parent_gets_the_settings_and_no_generated_field() {
    let collections = parse_sdl(SDL).unwrap();
    let article = &collections[0];
    let names: Vec<&str> = article.fields.iter().map(|f| f.name.as_str()).collect();
    assert_eq!(names, vec!["_docID", "body", "title"]);
    let chunked = article.chunked_field("body").unwrap();
    assert_eq!(chunked.collection(&article.name), "Article__body_chunk");
    assert_eq!((chunked.max_chars, chunked.overlap), (1600, 0));
    assert!(article.chunk_of.is_none());
    assert!(article.field_by_name("Article__body_chunk").is_none());
}

#[test]
fn chunk_takes_max_chars_and_overlap() {
    let collections =
        parse_sdl("type Note { body: String @chunk(maxChars: 300, overlap: 2) }").unwrap();
    let chunked = collections[0].chunked_field("body").unwrap();
    assert_eq!((chunked.max_chars, chunked.overlap), (300, 2));
}

#[test]
fn an_embedded_chunk_defaults_to_the_models_input_limit() {
    let collections = parse_sdl(
        r#"type Note {
            body: String @chunk
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", maxTokens: 100)
        }"#,
    )
    .unwrap();
    assert_eq!(collections[0].chunked_field("body").unwrap().max_chars, 100);
    assert_eq!(collections[1].vector_embeddings[0].max_tokens, Some(100));
}

#[test]
fn an_explicit_chunk_width_is_capped_by_the_model_limit() {
    let collections = parse_sdl(
        r#"type Note {
            body: String @chunk(maxChars: 200)
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", maxTokens: 100)
        }"#,
    )
    .unwrap();
    assert_eq!(collections[0].chunked_field("body").unwrap().max_chars, 100);
}

#[test]
fn only_an_explicit_max_tokens_narrows_an_embedded_chunk() {
    let bare = parse_sdl(r#"type Note { body: String @chunk }"#).unwrap();
    for model in ["m", "text-embedding-3-small"] {
        let collections = parse_sdl(&format!(
            r#"type Note {{
                body: String @chunk
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "{model}")
            }}"#
        ))
        .unwrap();
        assert_eq!(
            collections[0].chunked_field("body").unwrap().max_chars,
            bare[0].chunked_field("body").unwrap().max_chars,
            "{model}"
        );
    }
}

#[test]
fn an_embedded_chunk_below_the_chunk_minimum_is_refused() {
    let err = parse_sdl(
        r#"type Note {
            body: String @chunk
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", maxTokens: 10)
        }"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("@chunk maxChars must be at least 64, got 10. Field: Note.body"),
        "{err}"
    );
}

#[test]
fn embedding_max_tokens_must_be_positive() {
    let err = parse_sdl(
        r#"type Note {
            body: String
            body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", maxTokens: 0)
        }"#,
    )
    .unwrap_err()
    .to_string();
    assert!(
        err.contains("@embedding maxTokens must be at least 1. Field: Note.body_v"),
        "{err}"
    );
}

#[test]
fn chunk_fields_are_sorted_whatever_the_sdl_order() {
    let collections =
        parse_sdl("type Note { summary: String @chunk body: String @chunk }").unwrap();
    let names: Vec<&str> = collections[0]
        .chunked_fields
        .iter()
        .map(|field| field.field_name.as_str())
        .collect();
    assert_eq!(names, ["body", "summary"]);
}

#[test]
fn chunk_ids_are_stable_across_parses() {
    let first = parse_sdl(SDL).unwrap();
    let second = parse_sdl(SDL).unwrap();
    assert_eq!(first, second);
}

#[test]
fn chunk_parent_keeps_its_policy_and_the_chunks_get_none() {
    let collections = parse_sdl(
        r#"type Article @policy(id: "p1", resource: "articles") {
            body: String @chunk
        }"#,
    )
    .unwrap();
    assert!(collections[0].policy.is_some());
    assert!(collections[1].policy.is_none());
    assert!(collections[1].reads_are_gated());
}

#[test]
fn chunk_is_refused_off_a_plain_string_field() {
    for sdl in [
        "type A { n: Int @chunk }",
        "type A { tags: [String] @chunk }",
        "type A { body: String @chunk @crdt(type: pcounter) }",
        "interface A { body: String @chunk }",
    ] {
        let err = parse_sdl(sdl).unwrap_err().to_string();
        assert!(err.contains("@chunk"), "{sdl}: {err}");
    }
}

#[test]
fn a_text_crdt_field_can_be_chunked() {
    let collections =
        parse_sdl(r#"type Note { body: String @chunk(maxChars: 64) @crdt(type: text) }"#).unwrap();
    assert_eq!(collections[0].chunked_fields[0].field_name, "body");
    assert_eq!(collections[1].name, "Note__body_chunk");
}

#[test]
fn a_text_crdt_field_with_an_embedding_cannot_be_chunked() {
    assert_eq!(
        refusal(
            r#"type Note {
                body: String @chunk(maxChars: 64) @crdt(type: text)
                body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://e")
            }"#,
        ),
        "parse error: @chunk on a Text CRDT field cannot have an @embedding. Field: Note.body"
    );
}

#[test]
fn chunk_refuses_a_tiny_limit() {
    let err = parse_sdl("type A { body: String @chunk(maxChars: 10) }")
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("maxChars must be at least 64, got 10. Field: A.body"),
        "{err}"
    );
}

#[test]
fn chunk_refuses_names_that_are_taken() {
    let taken_type = r#"
        type A { body: String @chunk }
        type A__body_chunk { x: String }
    "#;
    assert!(parse_sdl(taken_type)
        .unwrap_err()
        .to_string()
        .contains("already taken"));
}

#[test]
fn chunk_settings_are_part_of_both_identities() {
    let ids = |max_chars: u32, overlap: u32| {
        let sdl = format!(
            "type Note {{ body: String @chunk(maxChars: {max_chars}, overlap: {overlap}) }}"
        );
        parse_sdl(&sdl)
            .unwrap()
            .into_iter()
            .map(|c| (c.collection_id, c.version_id))
            .collect::<Vec<_>>()
    };
    let base = ids(64, 0);
    assert_ne!(base, ids(1600, 0));
    assert_ne!(base, ids(64, 1));
    for (other, base) in ids(1600, 0).iter().zip(&base) {
        assert_ne!(other.0, base.0);
        assert_ne!(other.1, base.1);
    }
}

#[test]
fn chunk_field_order_does_not_change_the_identity() {
    let first =
        parse_sdl("type Note { a: String @chunk  b: String @chunk(maxChars: 300) }").unwrap();
    let second =
        parse_sdl("type Note { b: String @chunk(maxChars: 300)  a: String @chunk }").unwrap();
    assert_eq!(first[0].version_id, second[0].version_id);
}

fn refusal(sdl: &str) -> String {
    parse_sdl(sdl).unwrap_err().to_string()
}

#[test]
fn a_field_whose_name_starts_with_an_underscore_can_be_chunked() {
    let parsed = parse_sdl("type R { _x: String @chunk }").unwrap();
    assert!(parsed.iter().any(|version| version.name == "R___x_chunk"));
}

#[test]
fn chunk_refuses_an_unknown_argument() {
    assert_eq!(
        refusal("type R { s: String @chunk(size: 100) }"),
        "parse error: @chunk has no argument size. It takes maxChars and overlap. Field: R.s"
    );
}

#[test]
fn chunk_refuses_a_second_chunk_on_one_field() {
    assert_eq!(
        refusal("type R { s: String @chunk(maxChars: 64) @chunk(maxChars: 100) }"),
        "parse error: @chunk can only be used once on a field. Field: R.s"
    );
}

fn known(names: &[&str]) -> RapidHashMap<String, String> {
    names
        .iter()
        .map(|name| (name.to_string(), format!("{name}-id")))
        .collect()
}

#[test]
fn a_chunk_name_is_not_taken_when_its_parent_is_already_known() {
    let collections =
        parse_sdl_with_known_collections(SDL, known(&["Article", "Article__body_chunk"])).unwrap();
    let names: Vec<&str> = collections.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, vec!["Article", "Article__body_chunk"]);
}

#[test]
fn a_stored_collection_takes_the_chunk_name_of_a_new_parent() {
    let err = parse_sdl_with_known_collections(SDL, known(&["Article__body_chunk"]))
        .unwrap_err()
        .to_string();
    assert_eq!(
        err,
        "parse error: @chunk needs the type name Article__body_chunk, which is already taken"
    );
}

#[test]
fn chunk_refuses_a_repeated_argument() {
    assert_eq!(
        refusal("type R { s: String @chunk(maxChars: 64, maxChars: 10) }"),
        "parse error: @chunk has maxChars twice. Field: R.s"
    );
}

/// The splitter version leaves the IDs as they were. The chunk collection's
/// pin is the one with its `sourceCID` field.
#[test]
fn chunk_ids_match_the_ones_made_before_the_splitter_version() {
    let ids: Vec<(String, String)> = parse_sdl(SDL)
        .unwrap()
        .into_iter()
        .map(|c| (c.collection_id, c.version_id))
        .collect();
    let pinned = |id: &str| (id.to_string(), id.to_string());
    assert_eq!(
        ids,
        vec![
            pinned("bafyreibhwcm7e5z3dnkm4bdln3brw2yzepkcuedo2gm5tndai37xxshypu"),
            pinned("bafyreig7cuac77bgjpez7tkhkpaurzie2fwb2elss3n2rt43ubf7kruhka"),
        ]
    );
}

const EMBEDDED_SDL: &str = r#"
    type Article {
        title: String
        body: String @chunk
        body_v: [Float32!] @embedding(fields: ["body"], provider: "openai", model: "m", url: "http://e") @index(vector: {dimensions: 3})
        title_v: [Float32!] @embedding(fields: ["title"], provider: "openai", model: "m", url: "http://e")
    }
"#;

#[test]
fn an_embedding_of_a_chunked_field_moves_to_the_chunk_collection() {
    let collections = parse_sdl(EMBEDDED_SDL).unwrap();
    let (article, chunk) = (&collections[0], &collections[1]);
    assert!(article.field_by_name("body_v").is_none());
    assert!(article.indexes.iter().all(|index| !index.is_vector()));
    let embeddings: Vec<_> = article
        .vector_embeddings
        .iter()
        .map(|e| e.field_name.as_str())
        .collect();
    assert_eq!(embeddings, vec!["title_v"]);

    let [embedding] = chunk.vector_embeddings.as_slice() else {
        panic!("one embedding on the chunks: {:?}", chunk.vector_embeddings);
    };
    assert_eq!(embedding.field_name, "body_v");
    assert_eq!(embedding.fields, vec!["text".to_string()]);
    assert_eq!(
        (
            embedding.provider.as_str(),
            embedding.model.as_str(),
            embedding.url.as_str()
        ),
        ("openai", "m", "http://e")
    );
    let vector = chunk
        .indexes
        .iter()
        .find(|index| index.is_vector())
        .unwrap();
    assert_eq!(vector.fields[0].name, "body_v");
    assert_eq!(vector.vector().unwrap().dimensions, 3);
}

#[test]
fn an_embedding_of_a_chunked_field_with_a_template_is_refused() {
    let sdl = r#"type Article {
        body: String @chunk
        body_v: [Float32!] @embedding(fields: ["body"], template: "{{ .body }}")
    }"#;
    let err = parse_sdl(sdl).unwrap_err().to_string();
    assert!(
        err.contains(
            "@embedding over a @chunk field must embed only that field. Field: Article.body_v"
        ),
        "{err}"
    );
}

#[test]
fn a_template_embedding_that_reads_a_chunked_field_is_refused() {
    let sdl = r#"type Article {
        body: String @chunk
        body_v: [Float32!] @embedding(template: "{{ .body }}")
    }"#;
    let err = parse_sdl(sdl).unwrap_err().to_string();
    assert!(
        err.contains(
            "@embedding over a @chunk field must embed only that field. Field: Article.body_v"
        ),
        "{err}"
    );
}

#[test]
fn a_template_read_after_a_quoted_closing_brace_is_refused() {
    let sdl = r#"type Article {
        title: String
        body: String @chunk
        title_v: [Float32!] @embedding(fields: ["title"], template: "{{ printf \"%s}}\" .body }}")
    }"#;
    let err = parse_sdl(sdl).unwrap_err().to_string();
    assert!(
        err.contains(
            "@embedding over a @chunk field must embed only that field. Field: Article.title_v"
        ),
        "{err}"
    );
}

#[test]
fn a_chunked_field_named_only_in_a_template_comment_stays_on_the_parent() {
    let sdl = r#"type Article {
        title: String
        body: String @chunk
        title_v: [Float32!] @embedding(fields: ["title"], template: "{{ .title }} {{/* .body */}}")
    }"#;
    let collections = parse_sdl(sdl).unwrap();
    let names: Vec<&str> = collections[0]
        .vector_embeddings
        .iter()
        .map(|e| e.field_name.as_str())
        .collect();
    assert_eq!(names, vec!["title_v"]);
    assert!(collections[1].vector_embeddings.is_empty());
}

#[test]
fn chunk_declares_the_current_splitter_version() {
    let article = &parse_sdl(SDL).unwrap()[0];
    assert_eq!(
        article.chunked_field("body").unwrap().splitter_version,
        chunk_split::split::SplitterVersion::CURRENT.number()
    );
}

#[test]
fn an_embedding_field_named_like_a_chunk_field_is_refused() {
    let sdl = r#"type Article {
        body: String @chunk
        text: [Float32!] @embedding(fields: ["body"])
    }"#;
    let err = parse_sdl(sdl).unwrap_err().to_string();
    assert!(
        err.contains(
            "@chunk needs the field name Article__body_chunk.text, which is already taken"
        ),
        "{err}"
    );
}

#[test]
fn an_embedding_field_named_source_cid_is_refused() {
    let sdl = r#"type Article {
        body: String @chunk
        sourceCID: [Float32!] @embedding(fields: ["body"])
    }"#;
    let err = parse_sdl(sdl).unwrap_err().to_string();
    assert!(
        err.contains(
            "@chunk needs the field name Article__body_chunk.sourceCID, which is already taken"
        ),
        "{err}"
    );
}

#[test]
fn a_fulltext_of_a_chunked_field_indexes_the_chunk_text() {
    let sdl = r#"type Article {
        title: String
        body: String @chunk(maxChars: 64) @fulltext(language: "spanish", k1: 1.5, b: 0.5)
    }"#;
    let collections = parse_sdl(sdl).unwrap();
    let (article, chunk) = (&collections[0], &collections[1]);
    assert!(article.fulltext_indexes.is_empty());
    let [fulltext] = chunk.fulltext_indexes.as_slice() else {
        panic!("one index on the chunks: {:?}", chunk.fulltext_indexes);
    };
    assert_eq!(fulltext.field_name, "text");
    assert_eq!(
        (fulltext.language.as_str(), fulltext.k1, fulltext.b),
        ("spanish", 1.5, 0.5)
    );
}

#[test]
fn a_fulltext_of_a_field_that_is_not_chunked_stays_on_the_parent() {
    let sdl = r#"type Article {
        title: String @fulltext
        body: String @chunk
    }"#;
    let collections = parse_sdl(sdl).unwrap();
    let (article, chunk) = (&collections[0], &collections[1]);
    let names: Vec<&str> = article
        .fulltext_indexes
        .iter()
        .map(|fulltext| fulltext.field_name.as_str())
        .collect();
    assert_eq!(names, vec!["title"]);
    assert!(chunk.fulltext_indexes.is_empty());
}

#[test]
fn each_chunked_field_carries_only_its_own_fulltext() {
    let sdl = r#"type Article {
        body: String @chunk(maxChars: 64) @fulltext(language: "spanish")
        summary: String @chunk(maxChars: 64) @fulltext(language: "french")
    }"#;
    let collections = parse_sdl(sdl).unwrap();
    let language_of = |chunk: &str| {
        let collection = collections
            .iter()
            .find(|collection| collection.name == chunk)
            .unwrap();
        let [fulltext] = collection.fulltext_indexes.as_slice() else {
            panic!("one index on {chunk}: {:?}", collection.fulltext_indexes);
        };
        assert_eq!(fulltext.field_name, "text");
        fulltext.language.clone()
    };
    assert_eq!(language_of("Article__body_chunk"), "spanish");
    assert_eq!(language_of("Article__summary_chunk"), "french");
}
