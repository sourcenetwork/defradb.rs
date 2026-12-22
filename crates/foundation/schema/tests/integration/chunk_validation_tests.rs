//! Patches may not change `@chunk` settings or a generated chunk collection.

use defra_core::{DEFAULT_CUTTER, DEFAULT_SPLITTER_VERSION};
use schema::definition_validation::{
    validate_collection_changes, validate_new_collections_with_existing,
    validate_stored_embedding_changes,
};
use schema::{
    CType, ChunkSettingsChange, ChunkSource, ChunkedField, CollectionVersion, Commitments,
    FieldDescription, FieldKind, QuerySource,
};

fn article() -> CollectionVersion {
    let mut article = CollectionVersion::new(
        "Article",
        "v-article",
        "c-article",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "body", FieldKind::string(), CType::LwwRegister),
        ],
    );
    article.chunked_fields.push(ChunkedField {
        field_name: "body".into(),
        max_chars: 1600,
        overlap: 0,
        splitter_version: DEFAULT_SPLITTER_VERSION,
        cutter: DEFAULT_CUTTER.into(),
    });
    article
}

fn chunk() -> CollectionVersion {
    let mut chunk = CollectionVersion::new(
        "Article__body_chunk",
        "v-chunk",
        "c-chunk",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "text", FieldKind::string(), CType::LwwRegister),
        ],
    );
    chunk.chunk_of = Some(ChunkSource {
        collection: "Article".into(),
        field_name: "body".into(),
    });
    chunk
}

fn check(old: Vec<CollectionVersion>, new: Vec<CollectionVersion>) -> Result<(), String> {
    validate_collection_changes(&old, &new).map_err(|error| error.to_string())
}

#[test]
fn unchanged_chunk_settings_pass() {
    assert!(check(vec![article(), chunk()], vec![article(), chunk()]).is_ok());
}

#[test]
fn changing_max_chars_is_refused() {
    let mut patched = article();
    patched.chunked_fields[0].max_chars = 800;
    let err = check(vec![article(), chunk()], vec![patched, chunk()]).unwrap_err();
    assert!(
        err.to_string().contains("chunk settings cannot be mutated"),
        "{err}"
    );
}

#[test]
fn dropping_the_generated_flag_is_refused() {
    let mut patched = chunk();
    patched.chunk_of = None;
    let err = check(vec![article(), chunk()], vec![article(), patched]).unwrap_err();
    assert!(
        err.to_string().contains("chunk settings cannot be mutated"),
        "{err}"
    );
}

#[test]
fn adding_a_field_to_a_chunk_collection_is_refused() {
    let mut patched = chunk();
    patched.fields.push(FieldDescription::new(
        "3",
        "extra",
        FieldKind::string(),
        CType::LwwRegister,
    ));
    let err = check(vec![article(), chunk()], vec![article(), patched]).unwrap_err();
    assert!(
        err.to_string().contains("fields cannot be mutated"),
        "{err}"
    );
}

fn placeholder(of: &CollectionVersion) -> CollectionVersion {
    let mut placeholder =
        CollectionVersion::new(&of.name, &of.version_id, &of.collection_id, vec![]);
    placeholder.is_placeholder = true;
    placeholder
}

#[test]
fn filling_a_placeholder_with_chunk_settings_is_refused() {
    let err = check(vec![placeholder(&article())], vec![article()]).unwrap_err();
    assert!(
        err.to_string()
            .contains("chunk settings cannot be added by a patch"),
        "{err}"
    );
}

#[test]
fn filling_a_placeholder_with_a_chunk_collection_is_refused() {
    let err = check(vec![placeholder(&chunk())], vec![chunk()]).unwrap_err();
    assert!(
        err.to_string()
            .contains("chunk settings cannot be added by a patch"),
        "{err}"
    );
}

#[test]
fn a_view_with_a_chunked_field_is_refused() {
    let mut view = article();
    view.query = Some(QuerySource::new(serde_json::json!({ "Name": "Source" })));
    let err = validate_new_collections_with_existing(&[view, chunk()], &[]).unwrap_err();
    assert_eq!(
        err.to_string(),
        "@chunk is not allowed in a view. Field: Article.body"
    );
}

#[test]
fn a_chunked_collection_that_is_not_a_view_is_created() {
    assert!(validate_new_collections_with_existing(&[article(), chunk()], &[]).is_ok());
}

fn generated_chunk() -> CollectionVersion {
    let mut chunk = chunk();
    for (id, name, kind) in [
        ("3", "_sourceID", FieldKind::string()),
        ("4", "hash", FieldKind::string()),
        ("5", "source", FieldKind::string()),
        ("6", "sourceCID", FieldKind::string()),
    ] {
        chunk
            .fields
            .push(FieldDescription::new(id, name, kind, CType::LwwRegister));
    }
    chunk
}

fn first_version_errors(version: &CollectionVersion) -> Vec<String> {
    schema::chunk_settings_errors(version)
        .iter()
        .map(ToString::to_string)
        .collect()
}

#[test]
fn a_first_version_the_sdl_could_build_passes() {
    assert!(first_version_errors(&article()).is_empty());
    assert!(first_version_errors(&generated_chunk()).is_empty());
    assert!(schema::definition_validation::validate_new_collections(&[
        article(),
        generated_chunk()
    ])
    .is_ok());
}

#[test]
fn a_first_version_below_the_minimum_max_chars_is_refused() {
    let mut article = article();
    article.chunked_fields[0].max_chars = schema::MIN_CHUNK_MAX_CHARS - 1;
    let err = schema::definition_validation::validate_new_collections(&[article]).unwrap_err();
    assert!(
        err.to_string()
            .contains("maxChars must be at least 64, got 63"),
        "{err}"
    );
}

#[test]
fn a_chunk_parent_on_a_collection_with_another_name_is_refused() {
    let mut article = article();
    article.chunk_of = Some(ChunkSource {
        collection: "Article".into(),
        field_name: "body".into(),
    });
    let errors = first_version_errors(&article);
    assert!(
        errors
            .iter()
            .any(|e| e.contains("whose chunk collection is Article__body_chunk")),
        "{errors:?}"
    );
}

#[test]
fn reordered_chunk_fields_pass() {
    let summary = ChunkedField {
        field_name: "summary".into(),
        max_chars: 800,
        overlap: 1,
        splitter_version: DEFAULT_SPLITTER_VERSION,
        cutter: DEFAULT_CUTTER.into(),
    };
    let with_summary = || {
        let mut article = article();
        article.fields.push(FieldDescription::new(
            "3",
            "summary",
            FieldKind::string(),
            CType::LwwRegister,
        ));
        article
    };
    let mut stored = with_summary();
    stored.chunked_fields.insert(0, summary.clone());
    let mut patched = with_summary();
    patched.chunked_fields.push(summary);
    let result = check(vec![stored, chunk()], vec![patched, chunk()]);
    assert!(result.is_ok(), "{result:?}");
}

/// Any version other than the default.
const OTHER_SPLITTER: u32 = DEFAULT_SPLITTER_VERSION + 1;

fn on_splitter(version: u32) -> CollectionVersion {
    let mut article = article();
    article.chunked_fields[0].splitter_version = version;
    article
}

#[test]
fn changing_the_splitter_version_is_refused() {
    let err = check(
        vec![article(), chunk()],
        vec![on_splitter(OTHER_SPLITTER), chunk()],
    )
    .unwrap_err();
    assert!(
        err.to_string().contains("chunk settings cannot be mutated"),
        "{err}"
    );
    assert_eq!(
        schema::chunk_settings_change(&article(), &on_splitter(OTHER_SPLITTER)),
        Some(ChunkSettingsChange::SplitterVersion)
    );
    let mut wider = on_splitter(OTHER_SPLITTER);
    wider.chunked_fields[0].max_chars = 800;
    assert_eq!(
        schema::chunk_settings_change(&article(), &wider),
        Some(ChunkSettingsChange::ChunkedFields)
    );
}

#[test]
fn the_splitter_version_names_itself_in_the_refusal() {
    let err =
        schema::ensure_chunk_settings_kept(&article(), &on_splitter(OTHER_SPLITTER)).unwrap_err();
    assert!(
        err.to_string()
            .ends_with("Changed: the @chunk splitter version"),
        "{err}"
    );
    let schema::SchemaError::ChunkSettings(cause) = err else {
        panic!("expected the typed chunk settings cause");
    };
    assert!(matches!(
        *cause,
        schema::ChunkSettingsError::Changed {
            changed: ChunkSettingsChange::SplitterVersion,
            ..
        }
    ));
}

/// A first version on rules this node lacks is still valid; only cutting its text fails.
#[test]
fn a_first_version_on_another_splitter_version_passes_the_first_version_rules() {
    assert!(first_version_errors(&on_splitter(OTHER_SPLITTER)).is_empty());
}

fn identity(version: &CollectionVersion) -> cid::Cid {
    schema::generate_collection_cid_full_with_query(
        Some(&version.name),
        &[],
        1,
        &[],
        None,
        None,
        Commitments::of(version),
    )
    .unwrap()
}

#[test]
fn the_splitter_version_is_part_of_the_identity() {
    assert_eq!(
        identity(&article()),
        identity(&on_splitter(DEFAULT_SPLITTER_VERSION))
    );
    assert_ne!(identity(&article()), identity(&on_splitter(OTHER_SPLITTER)));
}

/// The stored record omits the default, so records stored before it read the same.
#[test]
fn the_stored_record_omits_the_default_splitter_version() {
    let stored = serde_json::to_value(&article().chunked_fields[0]).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({ "Field": "body", "MaxChars": 1600, "Overlap": 0 })
    );
    let read: ChunkedField = serde_json::from_value(stored).unwrap();
    assert_eq!(read.splitter_version, DEFAULT_SPLITTER_VERSION);
    let versioned = serde_json::to_value(&on_splitter(OTHER_SPLITTER).chunked_fields[0]).unwrap();
    assert_eq!(versioned["SplitterVersion"], OTHER_SPLITTER);
    let read: ChunkedField = serde_json::from_value(versioned).unwrap();
    assert_eq!(read, on_splitter(OTHER_SPLITTER).chunked_fields[0]);
}

/// Any cutter other than the default.
const OTHER_CUTTER: &str = "sentence";

fn on_cutter(cutter: &str) -> CollectionVersion {
    let mut article = article();
    article.chunked_fields[0].cutter = cutter.into();
    article
}

#[test]
fn changing_the_cutter_is_refused() {
    assert_eq!(
        schema::chunk_settings_change(&article(), &on_cutter(OTHER_CUTTER)),
        Some(ChunkSettingsChange::Cutter)
    );
    let err = schema::ensure_chunk_settings_kept(&article(), &on_cutter(OTHER_CUTTER)).unwrap_err();
    assert!(
        err.to_string().ends_with("Changed: the @chunk cutter"),
        "{err}"
    );
}

/// A version naming no other cutter keeps the identity it had before cutters existed.
#[test]
fn the_cutter_is_part_of_the_identity() {
    assert_eq!(identity(&article()), identity(&on_cutter(DEFAULT_CUTTER)));
    assert_ne!(identity(&article()), identity(&on_cutter(OTHER_CUTTER)));
}

/// The stored record omits the default, so records stored before cutters read the same.
#[test]
fn the_stored_record_omits_the_default_cutter() {
    let stored = serde_json::to_value(&article().chunked_fields[0]).unwrap();
    assert_eq!(
        stored,
        serde_json::json!({ "Field": "body", "MaxChars": 1600, "Overlap": 0 })
    );
    let read: ChunkedField = serde_json::from_value(stored).unwrap();
    assert_eq!(read.cutter, DEFAULT_CUTTER);
    let named = serde_json::to_value(&on_cutter(OTHER_CUTTER).chunked_fields[0]).unwrap();
    assert_eq!(named["Cutter"], OTHER_CUTTER);
    let read: ChunkedField = serde_json::from_value(named).unwrap();
    assert_eq!(read, on_cutter(OTHER_CUTTER).chunked_fields[0]);
}

const RENAMED: &str = "Story";
const RENAMED_VERSION: &str = "v-renamed";
const CHANGED_NAME: &str = "Changed: the collection name";

/// A patch gives a renamed version a new version ID, so only the chunk rule sees the rename.
fn renamed(mut version: CollectionVersion) -> CollectionVersion {
    version.name = RENAMED.into();
    version.version_id = RENAMED_VERSION.into();
    version
}

fn active(mut version: CollectionVersion) -> CollectionVersion {
    version.is_active = true;
    version
}

#[test]
fn renaming_the_parent_is_refused() {
    assert_eq!(
        schema::chunk_settings_change(&article(), &renamed(article())),
        Some(ChunkSettingsChange::Name)
    );
    let err = check(
        vec![active(article()), active(chunk())],
        vec![active(renamed(article())), active(chunk())],
    )
    .unwrap_err();
    assert!(err.to_string().contains(CHANGED_NAME), "{err}");
}

#[test]
fn renaming_the_chunk_collection_is_refused() {
    assert_eq!(
        schema::chunk_settings_change(&chunk(), &renamed(chunk())),
        Some(ChunkSettingsChange::Name)
    );
    let err = schema::ensure_chunk_settings_kept(&chunk(), &renamed(chunk())).unwrap_err();
    assert!(err.to_string().ends_with(CHANGED_NAME), "{err}");
}

#[test]
fn renaming_a_collection_without_chunk_settings_is_allowed() {
    let plain = CollectionVersion::new(
        "Author",
        "v-author",
        "c-author",
        vec![FieldDescription::new(
            "1",
            "_docID",
            FieldKind::doc_id(),
            CType::LwwRegister,
        )],
    );
    assert_eq!(
        schema::chunk_settings_change(&plain, &renamed(plain.clone())),
        None
    );
}

fn embedding(field: &str, source: &str, model: &str) -> schema::VectorEmbeddingDescription {
    schema::VectorEmbeddingDescription::new(field, model, "openai").with_fields(vec![source.into()])
}

#[test]
fn removing_or_retargeting_a_chunk_collections_embedding_is_refused() {
    let mut embedded = chunk();
    embedded
        .vector_embeddings
        .push(embedding("body_v", "text", "m1"));
    for patched in [vec![], vec![embedding("another_v", "text", "m2")]] {
        let mut changed = embedded.clone();
        changed.vector_embeddings = patched;
        let err = check(vec![article(), embedded.clone()], vec![article(), changed]).unwrap_err();
        assert!(
            err.contains("a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk"),
            "{err}"
        );
    }
}

#[test]
fn switching_a_chunk_collections_embedding_model_is_allowed() {
    let mut embedded = chunk();
    embedded.fields.push(FieldDescription::new(
        "3",
        "body_v",
        FieldKind::ScalarArray(schema::ScalarArrayKind::Float32Array),
        CType::LwwRegister,
    ));
    embedded
        .vector_embeddings
        .push(embedding("body_v", "text", "m1"));
    let mut changed = embedded.clone();
    changed.vector_embeddings = vec![embedding("body_v", "text", "m2")];
    assert!(check(vec![article(), embedded], vec![article(), changed]).is_ok());
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.switch.refused")]
fn a_switch_cannot_clear_a_chunk_embeddings_settings() {
    let mut embedded = chunk();
    embedded
        .vector_embeddings
        .push(embedding("body_v", "text", "m1").with_url("https://api.openai.com/v1"));
    // A cleared value would resolve through each node's own defaults, so two
    // nodes would embed the same chunk with different settings.
    for clear in [0, 1, 2] {
        let mut cleared = embedded.clone();
        let description = &mut cleared.vector_embeddings[0];
        match clear {
            0 => description.provider = String::new(),
            1 => description.model = String::new(),
            _ => description.url = String::new(),
        }
        let err = check(vec![article(), embedded.clone()], vec![article(), cleared]).unwrap_err();
        assert!(
            err.contains("a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk"),
            "{err}"
        );
    }
}

#[test]
fn an_embedding_of_a_chunked_field_on_the_parent_is_refused() {
    let mut patched = article();
    patched
        .vector_embeddings
        .push(embedding("body_v", "body", "m1"));
    let err = check(vec![article(), chunk()], vec![patched, chunk()]).unwrap_err();
    assert!(
        err.contains("an embedding over a chunked field belongs to its chunk collection. Field: Article.body_v"),
        "{err}"
    );
}

#[test]
fn a_template_embedding_that_reads_a_chunked_field_on_the_parent_is_refused() {
    let mut patched = article();
    let mut templated = embedding("body_v", "body", "m1");
    templated.fields = vec![];
    templated.template = "{{ .body }}".into();
    patched.vector_embeddings.push(templated);
    let err = check(vec![article(), chunk()], vec![patched, chunk()]).unwrap_err();
    assert!(
        err.contains("an embedding over a chunked field belongs to its chunk collection. Field: Article.body_v"),
        "{err}"
    );
}

#[test]
#[mantra_macros::req_test("defra.chunk.embed.patch")]
fn a_stored_chunk_embedding_cannot_change_to_what_a_default_resolves() {
    let mut embedded = chunk();
    embedded
        .vector_embeddings
        .push(embedding("body_v", "text", "m1").with_url("https://proxy.example/v1"));
    let mut cleared = embedded.clone();
    cleared.vector_embeddings[0].url = String::new();
    // A node whose endpoint is `https://proxy.example/v1` (an OpenAI one)
    // stands in for the cleared URL of an OpenAI field, so both versions
    // resolve alike and the resolved check alone does not see the change
    // (this fixture's chunk collection has no `body_v` field, which that
    // check reports apart).
    let node = schema::VectorEmbeddingDefaults {
        url: "https://proxy.example/v1".into(),
        ..Default::default()
    };
    let resolve = |versions: Vec<CollectionVersion>| -> Vec<CollectionVersion> {
        versions
            .iter()
            .map(|version| schema::with_resolved_embeddings(version, &node))
            .collect()
    };
    let resolved = check(
        resolve(vec![article(), embedded.clone()]),
        resolve(vec![article(), cleared.clone()]),
    );
    assert!(
        !resolved
            .err()
            .unwrap_or_default()
            .contains("embeddings cannot be mutated"),
        "the resolved check sees no change"
    );
    let err = validate_stored_embedding_changes(&[article(), embedded], &[article(), cleared])
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("a generated chunk collection's embeddings cannot be mutated. Collection: Article__body_chunk"),
        "{err}"
    );
}
