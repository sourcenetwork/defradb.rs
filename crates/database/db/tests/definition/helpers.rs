use db::collection::Collection;
use db::definition::migration::helpers::*;
use document::Document;
use lens::LensDoc;
use schema::CollectionVersion;
use schema::FieldDescription;
use schema::FieldKind;
use storage::field_value::encode_field_value;

/// A DateTime field reindexed through a lens migration must produce
/// `NormalValue::Time`, matching the encoding that fresh document indexing
/// uses (`encode_time_*`). Returning `NormalValue::String`
/// here re-encodes the index entries as RFC3339 strings, which diverges
/// from freshly-built entries and from cursor seek keys (Time-encoded),
/// breaking index-seek pagination after a reindex.
#[test]
fn datetime_field_converts_to_time_not_string() {
    let field = FieldDescription::new(
        "1",
        "created_at",
        FieldKind::datetime(),
        schema::CType::LwwRegister,
    );
    let coll = CollectionVersion::new("test", "v1", "coll_test_001", vec![field]);

    let json = serde_json::Value::String("2026-05-29T13:06:28Z".to_string());
    let nv = json_to_native_value(&json, "created_at", &coll);

    let expected = chrono::DateTime::parse_from_rfc3339("2026-05-29T13:06:28Z").unwrap();
    assert_eq!(
        nv,
        document::NormalValue::Time(expected),
        "DateTime field must reindex to NormalValue::Time (got {nv:?})"
    );
}

/// The actual corruption guard: the index-key bytes a reindexed DateTime
/// value encodes to must be byte-identical to what the write path produces
/// for the same instant, in BOTH ascending and descending index directions.
/// (A regression to String encoding would change the type marker and the
/// magnitude bytes, landing cursor seeks at the wrong end of the index.)
#[test]
fn datetime_reindex_encodes_to_same_index_bytes_as_write_path() {
    let field = FieldDescription::new(
        "1",
        "created_at",
        FieldKind::datetime(),
        schema::CType::LwwRegister,
    );
    let coll = CollectionVersion::new("test", "v1", "coll_test_001", vec![field]);

    let rfc3339 = "2026-05-29T13:06:28Z";
    let reindexed = json_to_native_value(
        &serde_json::Value::String(rfc3339.to_string()),
        "created_at",
        &coll,
    );
    // What a freshly written document holds for this DateTime field.
    let write_path =
        document::NormalValue::Time(chrono::DateTime::parse_from_rfc3339(rfc3339).unwrap());

    for descending in [false, true] {
        let reindexed_bytes = encode_field_value(Vec::new(), &reindexed, descending).unwrap();
        let write_bytes = encode_field_value(Vec::new(), &write_path, descending).unwrap();
        assert_eq!(
            reindexed_bytes, write_bytes,
            "reindexed DateTime index bytes diverge from write path (descending={descending})"
        );
    }
}

/// Non-DateTime scalar coercions delegated to the shared converter keep
/// their prior reindex behavior.
#[test]
fn scalar_fields_reindex_to_native_values() {
    let coll = CollectionVersion::new(
        "test",
        "v1",
        "coll_test_001",
        vec![
            FieldDescription::new("1", "count", FieldKind::int(), schema::CType::LwwRegister),
            FieldDescription::new(
                "2",
                "ratio",
                FieldKind::float32(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new("3", "name", FieldKind::string(), schema::CType::LwwRegister),
        ],
    );

    assert_eq!(
        json_to_native_value(&serde_json::json!(7), "count", &coll),
        document::NormalValue::Int(7)
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!(2.5), "ratio", &coll),
        document::NormalValue::Float32(2.5)
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!("hi"), "name", &coll),
        document::NormalValue::String("hi".to_string())
    );
}

#[test]
fn blob_field_reads_base64_after_lens_materialization() {
    let collection = Collection::new(
        CollectionVersion::new(
            "Files",
            "v2",
            "files",
            vec![FieldDescription::new(
                "1",
                "data",
                FieldKind::blob(),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    );
    let mut lens_doc = LensDoc::new();
    lens_doc.insert("data".to_string(), serde_json::json!("AP8="));

    let migrated = lens_doc_to_document(
        lens_doc,
        &Document::new(collection.schema_arc()),
        &collection,
    );
    let blob = document::NormalValue::Blob(defra_core::BlobValue::inline(vec![0x00, 0xff]));
    assert_eq!(migrated.get("data"), Some(&blob));

    let persisted =
        Document::from_cbor(&migrated.to_cbor().unwrap(), collection.schema_arc()).unwrap();
    assert_eq!(persisted.get("data"), Some(&blob));
}

#[test]
fn a_blob_survives_the_lens_round_trip_as_a_blob() {
    let collection = Collection::new(
        CollectionVersion::new(
            "Files",
            "v2",
            "files",
            vec![FieldDescription::new(
                "1",
                "data",
                FieldKind::blob(),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    );
    let blob = defra_core::BlobValue::inline(vec![0x00, 0xff]);
    let mut original = Document::new(collection.schema_arc());
    original
        .set("data", document::NormalValue::Blob(blob.clone()))
        .unwrap();

    let lens_doc = db::LensedDocFetcher::doc_to_lens_doc(&original).unwrap();
    let migrated = lens_doc_to_document(lens_doc, &original, &collection);

    match migrated.get("data") {
        Some(document::NormalValue::Blob(round_tripped)) => {
            assert_eq!(round_tripped.id(), blob.id());
            assert_eq!(round_tripped.body(), blob.body());
            assert_eq!(round_tripped.inline_bytes(), Some(&[0x00, 0xff][..]));
        }
        other => panic!("a Blob the lens did not change must come back as a Blob (got {other:?})"),
    }
}

#[test]
fn lens_removed_field_is_returned_as_explicit_null() {
    let collection = Collection::new(
        CollectionVersion::new(
            "Users",
            "v2",
            "users",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
            ],
        ),
        crdt::Crdts::default(),
    );
    let mut original = Document::new(collection.schema_arc());
    original
        .set("name", document::NormalValue::String("Alice".to_string()))
        .unwrap();

    let migrated = lens_doc_to_document(LensDoc::new(), &original, &collection);

    assert_eq!(
        migrated.get("name"),
        Some(&document::NormalValue::Null),
        "a lens omission must be observable as a clear in the current query"
    );
    assert_eq!(
        Document::from_cbor(&migrated.to_cbor().unwrap(), collection.schema_arc())
            .unwrap()
            .get("name"),
        None,
        "nil fields remain omitted from persisted CBOR, matching Go"
    );
}

#[test]
fn scalar_arrays_reindex_to_native_values() {
    let coll = CollectionVersion::new(
        "test",
        "v1",
        "coll_test_001",
        vec![
            FieldDescription::new(
                "1",
                "bools",
                FieldKind::bool_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "2",
                "ints",
                FieldKind::int_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "3",
                "float64s",
                FieldKind::float64_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "4",
                "float32s",
                FieldKind::float32_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "5",
                "strings",
                FieldKind::string_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "6",
                "maybe_bools",
                FieldKind::nillable_bool_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "7",
                "maybe_ints",
                FieldKind::nillable_int_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "8",
                "maybe_float64s",
                FieldKind::nillable_float64_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "9",
                "maybe_float32s",
                FieldKind::nillable_float32_array(),
                schema::CType::LwwRegister,
            ),
            FieldDescription::new(
                "10",
                "maybe_strings",
                FieldKind::nillable_string_array(),
                schema::CType::LwwRegister,
            ),
        ],
    );

    assert_eq!(
        json_to_native_value(&serde_json::json!([true, false]), "bools", &coll),
        document::NormalValue::BoolArray(vec![true, false])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, 2]), "ints", &coll),
        document::NormalValue::IntArray(vec![1, 2])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, 2.5]), "float64s", &coll),
        document::NormalValue::Float64Array(vec![1.0, 2.5])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, 2.5]), "float32s", &coll),
        document::NormalValue::Float32Array(vec![1.0, 2.5])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!(["a", "b"]), "strings", &coll),
        document::NormalValue::StringArray(vec!["a".to_string(), "b".to_string()])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([true, null]), "maybe_bools", &coll),
        document::NormalValue::NillableBoolElementArray(vec![Some(true), None])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, null]), "maybe_ints", &coll),
        document::NormalValue::NillableIntElementArray(vec![Some(1), None])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, null]), "maybe_float64s", &coll),
        document::NormalValue::NillableFloat64ElementArray(vec![Some(1.0), None])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!([1, null]), "maybe_float32s", &coll),
        document::NormalValue::NillableFloat32ElementArray(vec![Some(1.0), None])
    );
    assert_eq!(
        json_to_native_value(&serde_json::json!(["a", null]), "maybe_strings", &coll),
        document::NormalValue::NillableStringElementArray(vec![Some("a".to_string()), None])
    );
}

#[test]
fn a_sealed_blob_keeps_its_key_through_a_lens_and_gets_no_other_documents_key() {
    let blob = |name: &str| {
        FieldDescription::new(name, name, FieldKind::blob(), schema::CType::LwwRegister)
    };
    let collection = Collection::new(
        CollectionVersion::new(
            "Recording",
            "v2",
            "recording",
            vec![blob("audio"), blob("copy")],
        ),
        crdt::Crdts::default(),
    );
    let sealed = |bytes: u8, seal: u8| {
        let mut list = pieces::PieceList::empty();
        list.push(pieces::PieceHash::of(&[seal]), 1).unwrap();
        let key = defra_core::blob::PieceKey::new([seal; 32]);
        defra_core::BlobValue::with_body(
            defra_core::BlobValue::inline(vec![bytes; 100_000]).id(),
            defra_core::BlobBody::sealed(list.root(), key),
        )
        .unwrap()
    };
    let mut original = Document::new(collection.schema_arc());
    original
        .set("audio", document::NormalValue::Blob(sealed(1, 1)))
        .unwrap();
    let answered = |field: &str, blob: &defra_core::BlobValue| {
        let answer =
            LensDoc::from_iter([(field.to_owned(), document::encoding::blob_to_json(blob))]);
        lens_doc_to_document(answer, &original, &collection)
    };

    // Two Blob values are equal when their bytes are, so the key is compared itself.
    let key = |doc: &Document, field: &str| match doc.get(field) {
        Some(document::NormalValue::Blob(blob)) => {
            assert!(blob.is_sealed(), "{field} stays sealed");
            blob.sealed_key().cloned()
        }
        other => panic!("{field} is no blob: {other:?}"),
    };
    let copied = answered("copy", &sealed(1, 1));
    assert!(key(&copied, "copy") == sealed(1, 1).sealed_key().cloned());
    assert!(copied.to_cbor().is_ok());

    for (bytes, seal) in [(2, 2), (1, 2), (2, 1)] {
        let foreign = answered("audio", &sealed(bytes, seal));
        assert!(
            key(&foreign, "audio").is_none(),
            "bytes {bytes} under seal {seal} get no key"
        );
    }
}
