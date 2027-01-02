use super::*;
use crdt::field::LwwField;
use crdt::FieldCrdt;

impl Collection {
    /// Matches Go's validateCollectionFieldDefaultValue.
    pub(crate) fn validate_default_values(schema: &CollectionVersion) -> Result<()> {
        for field in &schema.fields {
            if field.function.is_some() {
                continue;
            }
            let Some(default) = &field.default_value else {
                continue;
            };
            let is_blob = matches!(&field.kind, FieldKind::Scalar(scalar) if scalar.base_kind() == ScalarKind::NillableBlob);
            let value =
                query::plan::mutation::json_to_normal_value_with_kind(default, Some(&field.kind));
            let value = value.map_err(|error| {
                // A Blob default is applied without a writer to claim its bytes.
                if is_blob {
                    return Error::Other(format!(
                        "default field value is invalid. Collection: {}, Inner: Field '{}' default holds no bytes",
                        schema.name, field.name
                    ));
                }
                Error::Other(format!(
                    "default field value is invalid. Collection: {}, Inner: {}",
                    schema.name, error
                ))
            })?;

            if !is_value_compatible_with_kind(&value, &field.kind) {
                return Err(Error::Other(format!(
                    "default field value is invalid. Collection: {}, Inner: Field '{}' has incompatible type",
                    schema.name, field.name
                )));
            }

            if is_blob
                && !matches!(&value, document::NormalValue::Blob(blob) if blob.inline_bytes().is_some())
            {
                return Err(Error::Other(format!(
                    "default field value is invalid. Collection: {}, Inner: Field '{}' default holds no bytes",
                    schema.name, field.name
                )));
            }
        }
        Ok(())
    }

    /// Validate a document against this collection's schema.
    ///
    /// Returns an error if the document contains fields with incorrect types.
    /// Unknown fields (not in schema) are allowed for flexibility.
    pub fn validate_document(&self, doc: &Document) -> Result<()> {
        for field_def in &self.def.fields {
            if field_def.function.is_some() {
                // A function field stores nothing, and `Document::set` refuses
                // one. A value loaded from storage or computed for a read is
                // clean, but a caller holding a document can stage a write of
                // one through `get_mut` and name it in `modified_fields`, which
                // skips `set`. Such a value is refused here, as `set` refuses
                // it: only a dirty one is a write.
                if doc
                    .get_field_value(&field_def.name)
                    .is_some_and(|value| value.is_dirty())
                {
                    return Err(Error::Document(document::Error::FunctionFieldWrite(
                        field_def.name.clone(),
                    )));
                }
                continue;
            }
            // Skip _docID field - it's handled separately
            if field_def.name == "_docID" {
                continue;
            }

            match doc.get(&field_def.name) {
                Some(value)
                    if (value.is_nil() && !field_def.kind.is_nillable())
                        || (matches!(field_def.kind, FieldKind::ScalarArray(array) if !array.has_nillable_elements())
                            && has_null_element(value)) =>
                {
                    return Err(Error::InvalidDocument(format!(
                        "null value provided for non-nillable field. Name: {}",
                        field_def.name
                    )));
                }
                Some(value) if !is_value_compatible_with_kind(value, &field_def.kind) => {
                    return Err(Error::InvalidDocument(format!(
                        "Field '{}' has incompatible type: expected {:?}, got {:?}",
                        field_def.name, field_def.kind, value
                    )));
                }
                Some(value)
                    if field_def.size != 0
                        // Go only enforces `size` on scalar-array kinds; a JSON
                        // (or other non-array) field may still hold an array.
                        && matches!(field_def.kind, FieldKind::ScalarArray(_))
                        && value
                            .scalar_array_len()
                            .is_some_and(|len| len != field_def.size) =>
                {
                    return Err(Error::InvalidDocument(format!(
                        "array size mismatch. Actual: {}, Expected: {}",
                        value.scalar_array_len().unwrap_or_default(),
                        field_def.size
                    )));
                }
                None if !field_def.kind.is_nillable() => {
                    return Err(Error::InvalidDocument(format!(
                        "value not provided for non-nillable field. Name: {}",
                        field_def.name
                    )));
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// Parse every relation ID this write sets, as Go does on write. A value
    /// equal to the stored one is not re-parsed, so a document holding a relation
    /// ID an earlier version accepted can still have its other fields updated.
    pub fn validate_relation_ids(&self, doc: &Document, stored: Option<&Document>) -> Result<()> {
        for field_def in &self.def.fields {
            let is_relation_id = field_def.name != "_docID"
                && matches!(field_def.kind, FieldKind::Scalar(scalar) if scalar.base_kind() == ScalarKind::DocID);
            let Some(value @ NormalValue::String(id)) = doc.get(&field_def.name) else {
                continue;
            };
            if !is_relation_id || stored.and_then(|old| old.get(&field_def.name)) == Some(value) {
                continue;
            }
            DocID::from_string(id).map_err(|error| Error::InvalidDocument(error.to_string()))?;
        }
        Ok(())
    }

    pub fn validate_immutable_fields_unchanged(
        &self,
        old_doc: &Document,
        new_doc: &Document,
    ) -> Result<()> {
        self.validate_immutable_fields(old_doc, new_doc, |_| true)
    }

    pub(crate) fn validate_modified_immutable_fields(
        &self,
        old_doc: &Document,
        new_doc: &Document,
        modified: &rapidhash::RapidHashSet<String>,
    ) -> Result<()> {
        self.validate_immutable_fields(old_doc, new_doc, |name| modified.contains(name))
    }

    /// Refuse a change to each immutable field `checked` selects. A rewrite
    /// that stores the value already stored is not a change, whichever variant
    /// carries it: a stored value reads back without its kind.
    fn validate_immutable_fields<F>(
        &self,
        old_doc: &Document,
        new_doc: &Document,
        checked: F,
    ) -> Result<()>
    where
        F: ValidateImmutableFieldsCallback,
    {
        for field_def in self
            .def
            .fields
            .iter()
            .filter(|field| field.immutable && checked(&field.name))
        {
            // Values compare by the state a register stores for them.
            let stored = |value: &NormalValue| {
                let state =
                    if super::value::is_json_field(field_def) || field_def.kind.is_relation() {
                        LwwField.state(field_def, 0, value)
                    } else {
                        LwwField::stored(String::new(), 0, value)
                    };
                state.map(|state| state.value)
            };
            let old = old_doc.get(&field_def.name).unwrap_or(&NormalValue::Null);
            let new = new_doc.get(&field_def.name).unwrap_or(&NormalValue::Null);
            let unchanged = if super::value::is_float_register(field_def) {
                super::value::same_register(old, new, Some(field_def))
            } else {
                stored(old)
                    .and_then(|old| Ok(old == stored(new)?))
                    .map_err(|error| {
                        Error::InvalidDocument(format!(
                            "immutable field '{}' holds a value that cannot be stored: {error}",
                            field_def.name
                        ))
                    })?
            };
            if !unchanged {
                return Err(Error::InvalidDocument(format!(
                    "immutable field '{}' cannot be changed",
                    field_def.name
                )));
            }
        }
        Ok(())
    }
}

/// Check if a NormalValue is compatible with a FieldKind.
/// Whether an array value holds a null element, which a `[T!]` field refuses
/// as Go does.
fn has_null_element(value: &NormalValue) -> bool {
    match value {
        NormalValue::JsonArray(values) => values.iter().any(serde_json::Value::is_null),
        NormalValue::NillableBoolElementArray(values) => values.iter().any(Option::is_none),
        NormalValue::NillableIntElementArray(values) => values.iter().any(Option::is_none),
        NormalValue::NillableFloat64ElementArray(values) => values.iter().any(Option::is_none),
        NormalValue::NillableFloat32ElementArray(values) => values.iter().any(Option::is_none),
        NormalValue::NillableStringElementArray(values) => values.iter().any(Option::is_none),
        _ => false,
    }
}

pub(super) fn is_value_compatible_with_kind(value: &NormalValue, kind: &FieldKind) -> bool {
    if value.is_nil() {
        return kind.is_nillable();
    }

    match kind {
        FieldKind::Scalar(scalar) => is_value_compatible_with_scalar(value, *scalar),
        FieldKind::ScalarArray(array) => is_value_compatible_with_array(value, *array),
        // Relations are stored as document IDs (strings) or nested documents
        FieldKind::Relation { is_array, .. }
        | FieldKind::SelfRef { is_array, .. }
        | FieldKind::Named { is_array, .. } => {
            if *is_array {
                matches!(
                    value,
                    NormalValue::StringArray(_) | NormalValue::DocumentArray(_)
                )
            } else {
                matches!(value, NormalValue::String(_) | NormalValue::Document(_))
            }
        }
        _ => false,
    }
}

/// Check if a NormalValue is compatible with a ScalarKind.
fn is_value_compatible_with_scalar(value: &NormalValue, scalar: ScalarKind) -> bool {
    match scalar.base_kind() {
        ScalarKind::None => true,
        ScalarKind::DocID => matches!(value, NormalValue::String(_)),
        ScalarKind::NillableBool => {
            matches!(value, NormalValue::Bool(_) | NormalValue::NillableBool(_))
        }
        ScalarKind::NillableInt => {
            matches!(value, NormalValue::Int(_) | NormalValue::NillableInt(_))
        }
        ScalarKind::NillableFloat64 => {
            // Accept Int values for Float64 fields (common in JSON where 5 and 5.0 are equivalent)
            matches!(
                value,
                NormalValue::Float64(_)
                    | NormalValue::NillableFloat64(_)
                    | NormalValue::Int(_)
                    | NormalValue::NillableInt(_)
            )
        }
        ScalarKind::NillableFloat32 => {
            // Accept Int and Float64 values for Float32 fields (JSON only has one float type)
            matches!(
                value,
                NormalValue::Float32(_)
                    | NormalValue::NillableFloat32(_)
                    | NormalValue::Float64(_)
                    | NormalValue::NillableFloat64(_)
                    | NormalValue::Int(_)
                    | NormalValue::NillableInt(_)
            )
        }
        ScalarKind::NillableDateTime => match value {
            NormalValue::Time(_) | NormalValue::NillableTime(_) => true,
            // Document storage is schema-blind for DateTime: a `Time` round-trips
            // through CBOR as an untagged text string and reads back as `String`
            // (see document::encoding::coerce_stored_value_for_kind, which the
            // index path uses for the same reason). So updating ANY field on a
            // document that already holds a DateTime re-validates the stored value
            // as a String. Accept a String iff it parses as RFC3339 — a stored
            // `Time` always does, while genuinely-wrong strings still fail.
            NormalValue::String(s) => document::is_valid_rfc3339(s),
            NormalValue::NillableString(Some(s)) => document::is_valid_rfc3339(s),
            _ => false,
        },
        ScalarKind::NillableString => {
            matches!(
                value,
                NormalValue::String(_) | NormalValue::NillableString(_)
            )
        }
        // A stored Blob reads back as a Blob and is written as one: the bytes it
        // names, never a text form of them.
        ScalarKind::NillableBlob => matches!(value, NormalValue::Blob(_)),
        // CBOR preserves JSON content but not the Json wrapper: retained scalar
        // and array values return as their inferred native variants. Restrict
        // these to JSON-native values; binary/document/time values remain invalid.
        ScalarKind::NillableJson => {
            // An unrelated update carries the stored JSON frontier unchanged.
            // Reading or patching that field still requires a renderable value.
            if matches!(value, NormalValue::UnrenderableJson(_)) {
                return true;
            }
            matches!(
                value,
                NormalValue::Json(_)
                    | NormalValue::JsonArray(_)
                    | NormalValue::Bool(_)
                    | NormalValue::Int(_)
                    | NormalValue::Float64(_)
                    | NormalValue::Float32(_)
                    | NormalValue::String(_)
                    | NormalValue::BoolArray(_)
                    | NormalValue::IntArray(_)
                    | NormalValue::Float64Array(_)
                    | NormalValue::Float32Array(_)
                    | NormalValue::StringArray(_)
                    | NormalValue::NillableBoolElementArray(_)
                    | NormalValue::NillableIntElementArray(_)
                    | NormalValue::NillableFloat64ElementArray(_)
                    | NormalValue::NillableFloat32ElementArray(_)
                    | NormalValue::NillableStringElementArray(_)
            ) && document::encoding::normal_value_to_json(value).is_ok()
        }
        _ => false,
    }
}

/// Check if a NormalValue is compatible with a ScalarArrayKind.
fn is_value_compatible_with_array(value: &NormalValue, array: ScalarArrayKind) -> bool {
    // Accept empty arrays of any type (JSON can't infer type from empty array)
    if is_empty_array(value) {
        return true;
    }

    match array {
        ScalarArrayKind::BoolArray => matches!(value, NormalValue::BoolArray(_)),
        ScalarArrayKind::IntArray => matches!(value, NormalValue::IntArray(_)),
        ScalarArrayKind::Float64Array => {
            // Accept Int and Float32 arrays for Float64 fields (JSON might parse as ints,
            // embedding providers may return f32 vectors)
            matches!(
                value,
                NormalValue::Float64Array(_)
                    | NormalValue::Float32Array(_)
                    | NormalValue::IntArray(_)
            )
        }
        ScalarArrayKind::Float32Array => {
            // Accept Int and Float64 arrays for Float32 fields
            matches!(
                value,
                NormalValue::Float32Array(_)
                    | NormalValue::Float64Array(_)
                    | NormalValue::IntArray(_)
            )
        }
        ScalarArrayKind::StringArray => matches!(value, NormalValue::StringArray(_)),
        ScalarArrayKind::DateTimeArray => matches!(value, NormalValue::TimeArray(_)),
        // Nillable arrays: also accept the non-nillable version
        ScalarArrayKind::NillableBoolArray => {
            matches!(
                value,
                NormalValue::NillableBoolArray(_)
                    | NormalValue::NillableBoolElementArray(_)
                    | NormalValue::BoolArray(_)
            )
        }
        ScalarArrayKind::NillableIntArray => {
            matches!(
                value,
                NormalValue::NillableIntArray(_)
                    | NormalValue::NillableIntElementArray(_)
                    | NormalValue::IntArray(_)
            )
        }
        ScalarArrayKind::NillableFloat64Array => {
            matches!(
                value,
                NormalValue::NillableFloat64Array(_)
                    | NormalValue::NillableFloat64ElementArray(_)
                    | NormalValue::Float64Array(_)
                    | NormalValue::IntArray(_)
            )
        }
        ScalarArrayKind::NillableFloat32Array => {
            matches!(
                value,
                NormalValue::NillableFloat32Array(_)
                    | NormalValue::NillableFloat32ElementArray(_)
                    | NormalValue::Float32Array(_)
                    | NormalValue::Float64Array(_)
                    | NormalValue::IntArray(_)
            )
        }
        ScalarArrayKind::NillableStringArray => {
            matches!(
                value,
                NormalValue::NillableStringArray(_)
                    | NormalValue::NillableStringElementArray(_)
                    | NormalValue::StringArray(_)
            )
        }
        ScalarArrayKind::NillableDateTimeArray => {
            matches!(
                value,
                NormalValue::NillableTimeArray(_)
                    | NormalValue::NillableTimeElementArray(_)
                    | NormalValue::TimeArray(_)
            )
        }
        _ => false,
    }
}

/// Check if a NormalValue is an empty array of any type.
fn is_empty_array(value: &NormalValue) -> bool {
    match value {
        NormalValue::BoolArray(arr) => arr.is_empty(),
        NormalValue::IntArray(arr) => arr.is_empty(),
        NormalValue::Float32Array(arr) => arr.is_empty(),
        NormalValue::Float64Array(arr) => arr.is_empty(),
        NormalValue::StringArray(arr) => arr.is_empty(),
        NormalValue::TimeArray(arr) => arr.is_empty(),
        // NillableXxxArray wraps Option<Vec<_>>
        NormalValue::NillableBoolArray(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        NormalValue::NillableIntArray(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        NormalValue::NillableFloat32Array(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        NormalValue::NillableFloat64Array(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        NormalValue::NillableStringArray(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        NormalValue::NillableTimeArray(opt) => opt.as_ref().is_none_or(|v| v.is_empty()),
        // NillableXxxElementArray wraps Vec<Option<_>>
        NormalValue::NillableBoolElementArray(arr) => arr.is_empty(),
        NormalValue::NillableIntElementArray(arr) => arr.is_empty(),
        NormalValue::NillableFloat32ElementArray(arr) => arr.is_empty(),
        NormalValue::NillableFloat64ElementArray(arr) => arr.is_empty(),
        NormalValue::NillableStringElementArray(arr) => arr.is_empty(),
        NormalValue::NillableTimeElementArray(arr) => arr.is_empty(),
        // Stored values decode without their kind, so every empty array reads
        // back as an empty JSON array.
        NormalValue::JsonArray(arr) => arr.is_empty(),
        _ => false,
    }
}

trait ValidateImmutableFieldsCallback: Fn(&str) -> bool {}

impl<CallbackImplementation> ValidateImmutableFieldsCallback for CallbackImplementation where
    CallbackImplementation: Fn(&str) -> bool + ?Sized
{
}

#[test]
fn immutable_floats_check_the_stored_vote_in_full_and_modified_documents() {
    use crate::{AutoCommitMutator, DB};
    use query::mutator::DocMutator;

    workers::block_on(async {
        let db = Arc::new(DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Sample { score: Float32 @immutable wide: Float64 @immutable }",
        )
        .await
        .unwrap();
        let collection = db.require_collection("Sample").unwrap();
        let auto = AutoCommitMutator::new(db);
        let mut original = Document::new(collection.schema_arc());
        original.set("score", NormalValue::Int(16_777_217)).unwrap();
        original.set("wide", NormalValue::Int(7)).unwrap();
        let id = auto.create("Sample", original).await.unwrap().doc_id;
        let stored = auto.get_for_update("Sample", &id).await.unwrap().unwrap();
        assert_eq!(
            stored.get("score"),
            Some(&NormalValue::Float32(16_777_216.0))
        );

        // Exercise both validators directly: the mutator normally removes a
        // repeated vote before the modified-field validator sees it.
        assert_eq!(stored.get("wide"), Some(&NormalValue::Float64(7.0)));
        for (name, value, unchanged) in [
            ("score", NormalValue::Int(16_777_217), true),
            (
                "score",
                NormalValue::NillableFloat64(Some(16_777_216.5)),
                true,
            ),
            ("score", NormalValue::Int(16_777_218), false),
            ("wide", NormalValue::Int(7), true),
            ("wide", NormalValue::NillableInt(Some(7)), true),
            ("wide", NormalValue::Int(8), false),
        ] {
            let fields = rapidhash::RapidHashSet::from_iter([name.into()]);
            let mut input = stored.clone();
            input.set(name, value).unwrap();
            for result in [
                collection.validate_immutable_fields_unchanged(&stored, &input),
                collection.validate_modified_immutable_fields(&stored, &input, &fields),
            ] {
                if unchanged {
                    result.unwrap();
                } else {
                    assert!(matches!(
                        result,
                        Err(Error::InvalidDocument(message))
                            if message == format!("immutable field '{name}' cannot be changed")
                    ));
                }
            }
        }
    })
    .unwrap();
}

#[test]
fn creation_refuses_a_blob_default_that_holds_no_bytes() {
    let schema = CollectionVersion::new(
        "Files",
        "files_v1",
        "files",
        vec![schema::FieldDescription::new(
            "1",
            "data",
            FieldKind::blob(),
            schema::CType::LwwRegister,
        )
        .with_default(serde_json::json!({
            "hash": "bafkr4ihkr4ld3m4gqkjf4reryxsy2s5tkbxprqkow6fin2iiyvreuzzab4",
            "size": 5
        }))],
    );

    let error = Collection::validate_default_values(&schema).unwrap_err();

    let message = error.to_string();
    assert!(
        message.contains("default field value is invalid"),
        "{message}"
    );
    assert!(message.contains("default holds no bytes"), "{message}");
}
