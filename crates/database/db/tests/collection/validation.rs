use db::Collection;
use db::Error;
use document::Document;
use schema::CollectionVersion;
use schema::FieldDescription;
use schema::FieldKind;
use schema::ScalarKind;

fn filtered_collection() -> Collection {
    Collection::new(
        CollectionVersion::new(
            "AgentDoc",
            "agent_doc_version",
            "agent_doc_collection",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new(
                    "2",
                    "agent_did",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                )
                .as_immutable(),
                FieldDescription::new("3", "body", FieldKind::string(), schema::CType::LwwRegister),
            ],
        ),
        crdt::Crdts::default(),
    )
}

#[test]
fn immutable_field_validation_allows_other_field_changes() {
    let collection = filtered_collection();
    let old_doc = Document::from_json_str(
        r#"{"agent_did":"did:key:z6M","body":"before"}"#,
        collection.schema_arc(),
    )
    .unwrap();
    let new_doc = Document::from_json_str(
        r#"{"agent_did":"did:key:z6M","body":"after"}"#,
        collection.schema_arc(),
    )
    .unwrap();

    collection
        .validate_immutable_fields_unchanged(&old_doc, &new_doc)
        .unwrap();
}

#[test]
fn immutable_field_validation_rejects_key_changes() {
    let collection = filtered_collection();
    let old_doc = Document::from_json_str(
        r#"{"agent_did":"did:key:z6M","body":"before"}"#,
        collection.schema_arc(),
    )
    .unwrap();
    let new_doc = Document::from_json_str(
        r#"{"agent_did":"did:key:other","body":"before"}"#,
        collection.schema_arc(),
    )
    .unwrap();

    let result = collection.validate_immutable_fields_unchanged(&old_doc, &new_doc);
    assert!(
        matches!(result, Err(Error::InvalidDocument(message)) if message.contains("agent_did"))
    );
}

#[test]
fn immutable_json_uses_the_same_vote_for_loaded_and_input_arrays() {
    use document::NormalValue;
    use serde_json::json;

    let collection = Collection::new(
        crate::common::schema::parsed("type Item { meta: JSON @immutable }"),
        crdt::Crdts::default(),
    );
    let big = 9_007_199_254_740_993_i64;
    let mut stored = Document::new(collection.schema_arc());
    let mut input = Document::new(collection.schema_arc());
    stored
        .set(
            "meta",
            NormalValue::JsonArray(vec![json!(null), json!({"n": big})]),
        )
        .unwrap();
    input
        .set("meta", NormalValue::Json(json!([null, {"n": big}])))
        .unwrap();
    collection
        .validate_immutable_fields_unchanged(&stored, &input)
        .unwrap();

    input
        .set("meta", NormalValue::Json(json!([null, {"n": big - 1}])))
        .unwrap();
    assert!(matches!(
        collection.validate_immutable_fields_unchanged(&stored, &input),
        Err(Error::InvalidDocument(message)) if message == "immutable field 'meta' cannot be changed"
    ));
}

#[test]
fn non_nillable_field_rejects_null_and_missing_values() {
    let collection = Collection::new(
        CollectionVersion::new(
            "Event",
            "event_version",
            "event_collection",
            vec![FieldDescription::new(
                "1",
                "createdAt",
                FieldKind::Scalar(ScalarKind::DateTime),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    );

    let valid = Document::from_json_str(
        r#"{"createdAt":"2024-01-01T00:00:00Z"}"#,
        collection.schema_arc(),
    )
    .unwrap();
    collection.validate_document(&valid).unwrap();

    let null = Document::from_json_str(r#"{"createdAt":null}"#, collection.schema_arc()).unwrap();
    let error = collection.validate_document(&null).unwrap_err().to_string();
    assert!(error.contains("null value provided for non-nillable field. Name: createdAt"));

    let missing = Document::from_json_str("{}", collection.schema_arc()).unwrap();
    let error = collection
        .validate_document(&missing)
        .unwrap_err()
        .to_string();
    assert!(error.contains("value not provided for non-nillable field. Name: createdAt"));
}

#[test]
fn atomic_creation_rejects_an_unknown_relation_target() {
    workers::block_on(async {
        let database = std::sync::Arc::new(
            db::DB::open(storage::backends::RegolithStore::in_memory().unwrap())
                .await
                .unwrap(),
        );
        let error = database
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Post { author: Missing @relation(name: "missing_posts") @primary }"#,
            )
            .await
            .unwrap_err();

        assert!(error
            .to_string()
            .contains("no type found for given name. Field: author, Kind: Missing"));
    })
    .unwrap()
}

#[test]
fn creation_accepts_supported_scalar_defaults() {
    workers::block_on(async {
        let database = std::sync::Arc::new(
            db::DB::open(storage::backends::RegolithStore::in_memory().unwrap())
                .await
                .unwrap(),
        );
        database
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"
        type Defaults {
            active: Boolean @default(value: true)
            created: DateTime @default(value: "2000-07-23T03:00:00Z")
            name: String @default(value: "Bob")
            age: Int @default(value: 40)
            points: Float @default(value: 10)
            metadata: JSON @default(value: "{\"one\":1}")
            image: Blob @default(value: "ff0099")
        }
        "#,
            )
            .await
            .unwrap();
    })
    .unwrap()
}

#[test]
fn json_validation_preserves_non_json_and_nonfinite_rejection() {
    use document::NormalValue;
    let collection = Collection::new(
        CollectionVersion::new(
            "JsonDoc",
            "json_doc_version",
            "json_doc_collection",
            vec![FieldDescription::new(
                "1",
                "payload",
                FieldKind::json(),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    );
    for value in [
        NormalValue::Bytes(vec![1, 2]),
        NormalValue::BytesArray(vec![vec![1]]),
        NormalValue::Document(Box::new(Document::new(collection.schema_arc()))),
        NormalValue::DocumentArray(vec![Document::new(collection.schema_arc())]),
        NormalValue::Time(chrono::DateTime::parse_from_rfc3339("2026-01-01T00:00:00Z").unwrap()),
        NormalValue::Float64(f64::NAN),
        NormalValue::Float64(f64::INFINITY),
        NormalValue::Float64Array(vec![1.0, f64::NEG_INFINITY]),
        NormalValue::NillableFloat64ElementArray(vec![None, Some(f64::NAN)]),
        NormalValue::NillableFloat32ElementArray(vec![None, Some(f32::INFINITY)]),
    ] {
        let mut doc = Document::new(collection.schema_arc());
        doc.set("payload", value.clone()).unwrap();
        assert!(
            collection.validate_document(&doc).is_err(),
            "accepted non-JSON {value:?}"
        );
    }
}

#[test]
fn retained_json_scalar_values_do_not_relax_other_field_kinds() {
    use document::NormalValue;
    let collection = Collection::new(
        CollectionVersion::new(
            "StrictDoc",
            "strict_doc_version",
            "strict_doc_collection",
            vec![FieldDescription::new(
                "1",
                "payload",
                FieldKind::string(),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    );
    for value in [
        NormalValue::Bool(true),
        NormalValue::Int(1),
        NormalValue::JsonArray(vec![]),
    ] {
        let mut doc = Document::new(collection.schema_arc());
        doc.set("payload", value).unwrap();
        assert!(collection.validate_document(&doc).is_err());
    }
}

fn single_field_collection(name: &str, kind: FieldKind) -> Collection {
    Collection::new(
        CollectionVersion::new(
            "Users",
            "users_version",
            "users_collection",
            vec![FieldDescription::new(
                "1",
                name,
                kind,
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    )
}

#[test]
fn non_nillable_scalar_array_rejects_null_elements_like_go() {
    for (kind, json) in [
        (
            schema::ScalarArrayKind::IntArray,
            r#"{"values":[1,null,3]}"#,
        ),
        (
            schema::ScalarArrayKind::Float64Array,
            r#"{"values":[1.5,null]}"#,
        ),
        (
            schema::ScalarArrayKind::Float32Array,
            r#"{"values":[null,1.5]}"#,
        ),
        (
            schema::ScalarArrayKind::StringArray,
            r#"{"values":["a",null]}"#,
        ),
        (
            schema::ScalarArrayKind::BoolArray,
            r#"{"values":[true,null]}"#,
        ),
    ] {
        let collection = single_field_collection("values", FieldKind::ScalarArray(kind));
        let doc = Document::from_json_str(json, collection.schema_arc()).unwrap();
        let error = collection.validate_document(&doc).unwrap_err().to_string();
        assert!(
            error.contains("null value provided for non-nillable field. Name: values"),
            "{kind:?}: {error}"
        );
    }
}

#[test]
fn relation_id_of_wrong_length_is_rejected_like_go() {
    let collection = single_field_collection("_authorID", FieldKind::doc_id());
    let invalid = Document::from_json_str(
        r#"{"_authorID":"bae-35953ca-518d-9e6b-9ce6cd00eff5"}"#,
        collection.schema_arc(),
    )
    .unwrap();
    let error = collection
        .validate_relation_ids(&invalid, None)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains(
            "uuid: incorrect UUID length 30 in string \"35953ca-518d-9e6b-9ce6cd00eff5\""
        ),
        "{error}"
    );

    let valid = Document::from_json_str(
        r#"{"_authorID":"bae-c94acbfa-dd53-40d0-97f3-29ce16c333fc"}"#,
        collection.schema_arc(),
    )
    .unwrap();
    collection.validate_relation_ids(&valid, None).unwrap();

    // Setting a malformed ID over a valid one is refused; keeping a malformed
    // ID an earlier version stored is not, so other fields stay updatable.
    assert!(collection
        .validate_relation_ids(&invalid, Some(&valid))
        .is_err());
    collection
        .validate_relation_ids(&invalid, Some(&invalid))
        .unwrap();
}

#[test]
fn a_dirty_function_value_is_refused_but_a_clean_one_is_kept() {
    let collection = Collection::new(
        CollectionVersion::new(
            "Agent",
            "agent_version",
            "agent_collection",
            vec![
                FieldDescription::new(
                    "1",
                    "_docID",
                    FieldKind::doc_id(),
                    schema::CType::LwwRegister,
                ),
                FieldDescription::new("2", "name", FieldKind::string(), schema::CType::LwwRegister),
                FieldDescription::new(
                    "3",
                    "displayName",
                    FieldKind::string(),
                    schema::CType::LwwRegister,
                )
                .with_function("lens"),
            ],
        ),
        crdt::Crdts::default(),
    );

    // A computed value is read-only, not a write: an ordinary field may change
    // next to it.
    let mut clean = Document::from_json_str(r#"{"name":"Ada"}"#, collection.schema_arc()).unwrap();
    clean.set_virtual(
        "displayName".into(),
        document::NormalValue::String("Ada".into()),
    );
    clean
        .set("name", document::NormalValue::String("Grace".into()))
        .unwrap();
    collection.validate_document(&clean).unwrap();

    // A caller can bypass `Document::set` with `get_mut`, which stages the
    // write; that one is refused, as `set` would refuse it.
    let mut dirty = Document::from_json_str(r#"{"name":"Ada"}"#, collection.schema_arc()).unwrap();
    dirty.set_virtual(
        "displayName".into(),
        document::NormalValue::String("Ada".into()),
    );
    dirty
        .get_mut("displayName")
        .unwrap()
        .set_value(document::NormalValue::String("Hopper".into()));
    let error = collection
        .validate_document(&dirty)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("cannot write function field. Name: displayName"),
        "{error}"
    );
}
/// A DateTime array comes back from storage as RFC3339 text, because CBOR has
/// no tagged time. The load path restores the declared variants, so a stored
/// array validates; an element that is not RFC3339 leaves the value as stored
/// and is refused.
#[test]
fn stored_datetime_arrays_require_every_non_null_element_to_parse() {
    use document::NormalValue;

    let collection = single_field_collection(
        "values",
        FieldKind::ScalarArray(schema::ScalarArrayKind::NillableDateTimeArray),
    );
    let stored = |json: &str| {
        Document::from_cbor(
            &Document::from_json_str(json, collection.schema_arc())
                .unwrap()
                .to_cbor()
                .unwrap(),
            collection.schema_arc(),
        )
        .unwrap()
    };

    let valid = stored(r#"{"values":["2024-01-01T00:00:00.1Z",null]}"#);
    assert_eq!(
        valid.get("values"),
        Some(&NormalValue::NillableTimeElementArray(vec![
            Some(chrono::DateTime::parse_from_rfc3339("2024-01-01T00:00:00.1Z").unwrap()),
            None
        ]))
    );
    collection.validate_document(&valid).unwrap();
    assert_eq!(
        valid.to_map().unwrap()["values"],
        serde_json::json!(["2024-01-01T00:00:00.1Z", null])
    );

    let invalid = stored(r#"{"values":["2024-01-01T00:00:00.1Z",null,"bad"]}"#);
    let error = collection
        .validate_document(&invalid)
        .unwrap_err()
        .to_string();
    assert!(
        error.contains("Field 'values' has incompatible type"),
        "{error}"
    );

    let all_null = stored(r#"{"values":[null,null]}"#);
    collection.validate_document(&all_null).unwrap();

    let non_nillable = single_field_collection(
        "values",
        FieldKind::ScalarArray(schema::ScalarArrayKind::DateTimeArray),
    );
    let timestamp_with_null = Document::from_cbor(
        &Document::from_json_str(
            r#"{"values":["2024-01-01T00:00:00Z",null]}"#,
            non_nillable.schema_arc(),
        )
        .unwrap()
        .to_cbor()
        .unwrap(),
        non_nillable.schema_arc(),
    )
    .unwrap();
    assert!(non_nillable
        .validate_document(&timestamp_with_null)
        .is_err());
}
