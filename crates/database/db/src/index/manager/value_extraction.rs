//! Index value extraction and Cartesian product logic.

use crate::index::error::{Error, Result};
use document::NormalValue;
use rapidhash::HashSetExt;
use schema::{CollectionVersion, IndexDescription};
use storage::index::{IndexIterator, RangeIterator};

use super::IndexManager;

type ValueSets = Vec<Vec<NormalValue>>;

impl IndexManager {
    pub(crate) fn unique_index_keys(
        &self,
        doc: &document::Document,
        schema: &CollectionVersion,
    ) -> Result<rapidhash::RapidHashSet<Vec<u8>>> {
        let mut keys = rapidhash::RapidHashSet::new();
        for index in self.indexes.values() {
            if !matches!(index, super::IndexType::Unique(_)) {
                continue;
            }
            for values in self.extract_index_values(doc, index.description(), schema)? {
                if !values.iter().any(NormalValue::is_never_unique) {
                    keys.insert(self.encode_index_key(index.description(), &values)?);
                }
            }
        }
        Ok(keys)
    }

    pub(super) fn encode_index_key(
        &self,
        desc: &IndexDescription,
        values: &[NormalValue],
    ) -> Result<Vec<u8>> {
        let fields = values
            .iter()
            .zip(&desc.fields)
            .map(|(value, field)| {
                storage::keys::datastore::IndexedField::new(value.clone(), field.descending)
            })
            .collect();
        storage::keys::IndexDataStoreKey::new(self.collection_short_id, desc.id, fields)
            .try_bytes()
            .map_err(Error::Storage)
    }

    /// A legacy JSON frontier may no longer render the leaves it indexed.
    /// Recover only the entries held by this document when moving or removing
    /// its keys. The validated scan covers both unique holders
    /// and entries with the document ID in the key (nulls and empty arrays).
    pub(super) async fn previous_index_values(
        &self,
        datastore: &datastore::NamespaceView,
        doc: &document::Document,
        doc_short_id: u64,
        desc: &IndexDescription,
        schema: &CollectionVersion,
    ) -> Result<Vec<Vec<NormalValue>>> {
        match self.extract_index_values(doc, desc, schema) {
            Err(Error::Document(document::Error::StoredJsonTooDeep)) if desc.is_ordered() => {}
            result => return result,
        }

        let mut entries = RangeIterator::new_prefix_with(
            datastore,
            self.collection_short_id,
            desc,
            desc.resolved_unique(),
            &[],
            false,
            true,
        )
        .await?;
        let mut values = Vec::new();
        while let Some(entry) = entries.next_for_document(doc_short_id).await? {
            values.push(entry.values);
        }
        entries.close().await?;
        Ok(values)
    }

    /// Only byte-identical opaque fields may reuse their stored keys. A drain
    /// knows the old keys but not the old document, so check before owing it.
    fn check_opaque_columns(
        old_doc: &document::Document,
        new_doc: &document::Document,
        desc: &IndexDescription,
    ) -> Result<()> {
        for field in &desc.fields {
            let value = new_doc.get(&field.name);
            if matches!(value, Some(NormalValue::UnrenderableJson(_)))
                && value != old_doc.get(&field.name)
            {
                return Err(document::Error::StoredJsonTooDeep.into());
            }
        }
        Ok(())
    }

    /// Owe deferred work or return the rows to move inline.
    pub(super) async fn index_update(
        &self,
        datastore: &datastore::NamespaceView,
        old_doc: &document::Document,
        new_doc: &document::Document,
        doc_short_id: u64,
        desc: &IndexDescription,
        schema: &CollectionVersion,
    ) -> Result<Option<(ValueSets, ValueSets)>> {
        if self.is_deferred(desc, schema) {
            Self::check_opaque_columns(old_doc, new_doc, desc)?;
            // Equality cannot suppress a blind write: a merge may already
            // see its own effect and an increment need not read its base.
            self.owe(datastore, desc, doc_short_id).await?;
            return Ok(None);
        }
        if desc
            .fields
            .iter()
            .all(|field| old_doc.get(&field.name) == new_doc.get(&field.name))
        {
            return Ok(None);
        }
        Self::check_opaque_columns(old_doc, new_doc, desc)?;
        let old = self
            .previous_index_values(datastore, old_doc, doc_short_id, desc, schema)
            .await?;
        let new = match self.extract_index_values(new_doc, desc, schema) {
            Err(Error::Document(document::Error::StoredJsonTooDeep)) if desc.is_ordered() => {
                Self::carry_index_values(new_doc, desc, schema, &old)?
            }
            result => result?,
        };
        if old == new {
            return Ok(None);
        }
        // In a multi-valued unique index a surviving leaf may also belong to
        // a peer. Deleting and re-claiming it would turn an unchanged claim
        // into a new local uniqueness violation.
        if desc.resolved_unique() && (old.len() > 1 || new.len() > 1) {
            let mut retained = rapidhash::RapidHashSet::new();
            for values in &new {
                retained.insert(self.encode_index_key(desc, values)?);
            }
            let mut removed = Vec::new();
            for values in old {
                if !retained.contains(&self.encode_index_key(desc, &values)?) {
                    removed.push(values);
                }
            }
            return Ok(Some((removed, new)));
        }
        Ok(Some((old, new)))
    }

    /// Project owned rows onto their opaque columns as a tuple: a unique
    /// conflict may have left this document only some of the combinations.
    /// Each tuple appears just once even if an old array repeated it.
    pub(super) fn carry_index_values(
        doc: &document::Document,
        desc: &IndexDescription,
        schema: &CollectionVersion,
        old: &[Vec<NormalValue>],
    ) -> Result<ValueSets> {
        let mut opaque = Vec::new();
        let mut siblings = Vec::new();
        for (column, field) in desc.fields.iter().enumerate() {
            if matches!(doc.get(&field.name), Some(NormalValue::UnrenderableJson(_))) {
                opaque.push(column);
            } else {
                siblings.push(Self::index_field_values(doc, desc, schema, &field.name)?);
            }
        }
        let siblings = Self::cartesian_product(siblings);
        let mut seen = rapidhash::RapidHashSet::new();
        let mut rows = Vec::new();
        for row in old {
            let mut key = Vec::new();
            for &column in &opaque {
                key = storage::field_value::encode_field_value(
                    key,
                    &row[column],
                    desc.fields[column].descending,
                )?;
            }
            if seen.insert(key) {
                for sibling in &siblings {
                    let mut values = sibling.clone();
                    for &column in &opaque {
                        values.insert(column, row[column].clone());
                    }
                    rows.push(values);
                }
            }
        }
        Ok(rows)
    }

    /// Extract field values from a document for indexing.
    ///
    /// # Multi-Value Indexing (Arrays)
    ///
    /// When a field contains an array, multiple index entries are created - one per
    /// array element. For composite indexes with multiple array fields, the Cartesian
    /// product of all array elements is generated.
    ///
    /// Example: For document `{tags: ["a", "b"], categories: ["x", "y"]}` with a
    /// composite index on `(tags, categories)`, four index entries are created:
    /// `("a", "x")`, `("a", "y")`, `("b", "x")`, `("b", "y")`
    ///
    /// # Null Handling
    ///
    /// If a document is missing a field that is part of an index, the value is
    /// indexed as `NormalValue::Null`. This is intentional for nullable fields
    /// and allows documents with missing optional fields to be indexed.
    ///
    /// For unique indexes, multiple documents with NULL values for the same
    /// indexed field will all be indexed (NULL is not considered equal to NULL
    /// for uniqueness purposes).
    pub fn extract_index_values(
        &self,
        doc: &document::Document,
        index_desc: &IndexDescription,
        schema: &CollectionVersion,
    ) -> Result<Vec<Vec<NormalValue>>> {
        if index_desc.is_vector() {
            let mut tuple = Vec::with_capacity(index_desc.fields.len());
            for field in &index_desc.fields {
                let (value, _) = Self::index_input(doc, index_desc, schema, &field.name)?;
                tuple.push(Self::vector_value(value));
            }
            return Ok(vec![tuple]);
        }
        let mut field_value_sets = Vec::with_capacity(index_desc.fields.len());
        for field in &index_desc.fields {
            field_value_sets.push(Self::index_field_values(
                doc,
                index_desc,
                schema,
                &field.name,
            )?);
        }
        Ok(Self::cartesian_product(field_value_sets))
    }

    fn index_input<'a>(
        doc: &'a document::Document,
        index_desc: &IndexDescription,
        schema: &'a CollectionVersion,
        name: &str,
    ) -> Result<(&'a NormalValue, Option<&'a schema::FieldKind>)> {
        let field = schema.field_by_name(name);
        if !name.starts_with('_') && field.is_none() {
            return Err(Error::Other(format!(
                "index '{}' references field '{}' which does not exist in schema",
                index_desc.name, name
            )));
        }
        let value = doc.get(name).unwrap_or(&NormalValue::Null);
        if matches!(value, NormalValue::UnrenderableJson(_)) {
            return Err(document::Error::StoredJsonTooDeep.into());
        }
        Ok((value, field.map(|field| &field.kind)))
    }

    fn index_field_values(
        doc: &document::Document,
        index_desc: &IndexDescription,
        schema: &CollectionVersion,
        name: &str,
    ) -> Result<Vec<NormalValue>> {
        if name == "_docID" && index_desc.is_ordered() {
            let id = doc
                .id()
                .ok_or_else(|| Error::InvalidDocument("document must have an ID".into()))?;
            return Ok(vec![NormalValue::String(id.to_string())]);
        }
        let (value, kind) = Self::index_input(doc, index_desc, schema, name)?;
        // Reloaded JSON scalars and arrays can be native values. Use the
        // same leaf encoding on inserts, removals and opaque sibling repair.
        let value = match kind {
            Some(schema::FieldKind::Scalar(kind))
                if kind.base_kind() == schema::ScalarKind::NillableJson =>
            {
                return Ok(match value {
                    NormalValue::Json(json) => Self::json_index_values(json),
                    other => {
                        Self::json_index_values(&document::encoding::normal_value_to_json(other)?)
                    }
                });
            }
            Some(schema::FieldKind::Scalar(kind)) => {
                document::encoding::coerce_stored_value_for_kind(value.clone(), kind)
            }
            _ => value.clone(),
        };
        Ok(Self::expand_value_for_indexing(value))
    }

    /// Fresh JSON and mixed numeric CBOR arrays can still be JSON-shaped.
    /// Leave native arrays and invalid values to `VectorIndex::vector_of`.
    pub(crate) fn vector_value(value: &NormalValue) -> NormalValue {
        let items = match value {
            NormalValue::Json(serde_json::Value::Array(items)) | NormalValue::JsonArray(items) => {
                items
            }
            NormalValue::Json(serde_json::Value::Null) => return NormalValue::Null,
            _ => return value.clone(),
        };
        match items
            .iter()
            .map(serde_json::Value::as_f64)
            .collect::<Option<Vec<_>>>()
        {
            Some(numbers) => NormalValue::Float64Array(numbers),
            None => value.clone(),
        }
    }

    fn json_index_values(json: &serde_json::Value) -> Vec<NormalValue> {
        if json.is_null() {
            return vec![NormalValue::Null];
        }
        let entries = document::json_index_leaves(json);
        let has_value = entries.iter().any(|leaf| !leaf.is_empty_array_marker());
        let mut expanded = Vec::with_capacity(entries.len() + usize::from(!has_value));
        if !has_value {
            expanded.push(NormalValue::Null);
        }
        expanded.extend(entries.into_iter().map(NormalValue::JsonLeaf));
        expanded
    }

    /// Expand a value for multi-value indexing.
    ///
    /// Arrays are expanded into their elements. Empty arrays result in a single
    /// NULL value to ensure the document is still indexed.
    pub(super) fn expand_value_for_indexing(value: NormalValue) -> Vec<NormalValue> {
        macro_rules! expand_array {
            ($arr:expr, $variant:ident) => {
                if $arr.is_empty() {
                    vec![NormalValue::Null]
                } else {
                    Self::deduplicate_array_values($arr.iter().cloned())
                        .into_iter()
                        .map(NormalValue::$variant)
                        .collect()
                }
            };
        }

        macro_rules! expand_nillable_array {
            ($opt:expr, $variant:ident) => {
                match $opt {
                    Some(arr) => {
                        if arr.is_empty() {
                            vec![NormalValue::Null]
                        } else {
                            Self::deduplicate_array_values(arr.iter().cloned())
                                .into_iter()
                                .map(NormalValue::$variant)
                                .collect()
                        }
                    }
                    None => vec![NormalValue::Null],
                }
            };
        }

        macro_rules! expand_nillable_element_array {
            ($arr:expr, $variant:ident) => {
                if $arr.is_empty() {
                    vec![NormalValue::Null]
                } else {
                    Self::deduplicate_array_values($arr.iter().cloned())
                        .into_iter()
                        .map(|v| match v {
                            Some(val) => NormalValue::$variant(val),
                            None => NormalValue::Null,
                        })
                        .collect()
                }
            };
        }

        match value {
            NormalValue::Json(ref json) => Self::json_index_values(json),

            NormalValue::Null
            | NormalValue::Bool(_)
            | NormalValue::Int(_)
            | NormalValue::Float64(_)
            | NormalValue::Float32(_)
            | NormalValue::String(_)
            | NormalValue::Bytes(_)
            | NormalValue::Time(_)
            | NormalValue::Document(_)
            | NormalValue::JsonLeaf(_)
            | NormalValue::NillableBool(_)
            | NormalValue::NillableInt(_)
            | NormalValue::NillableFloat64(_)
            | NormalValue::NillableFloat32(_)
            | NormalValue::NillableString(_)
            | NormalValue::NillableBytes(_)
            | NormalValue::NillableTime(_)
            | NormalValue::NillableDocument(_) => vec![value],

            NormalValue::BoolArray(ref arr) => expand_array!(arr, Bool),
            NormalValue::IntArray(ref arr) => expand_array!(arr, Int),
            NormalValue::Float64Array(ref arr) => expand_array!(arr, Float64),
            NormalValue::Float32Array(ref arr) => expand_array!(arr, Float32),
            NormalValue::StringArray(ref arr) => expand_array!(arr, String),
            NormalValue::BytesArray(ref arr) => expand_array!(arr, Bytes),
            NormalValue::TimeArray(ref arr) => expand_array!(arr, Time),
            NormalValue::DocumentArray(ref arr) => {
                if arr.is_empty() {
                    vec![NormalValue::Null]
                } else {
                    arr.iter()
                        .map(|v| NormalValue::Document(Box::new(v.clone())))
                        .collect()
                }
            }
            // JSON array positions are part of their index paths, so repeated values stay distinct.
            NormalValue::JsonArray(ref arr) => {
                if arr.is_empty() {
                    vec![NormalValue::Null]
                } else {
                    arr.iter().cloned().map(NormalValue::Json).collect()
                }
            }

            NormalValue::NillableBoolArray(ref opt) => expand_nillable_array!(opt, Bool),
            NormalValue::NillableIntArray(ref opt) => expand_nillable_array!(opt, Int),
            NormalValue::NillableFloat64Array(ref opt) => expand_nillable_array!(opt, Float64),
            NormalValue::NillableFloat32Array(ref opt) => expand_nillable_array!(opt, Float32),
            NormalValue::NillableStringArray(ref opt) => expand_nillable_array!(opt, String),
            NormalValue::NillableBytesArray(ref opt) => expand_nillable_array!(opt, Bytes),
            NormalValue::NillableTimeArray(ref opt) => expand_nillable_array!(opt, Time),
            NormalValue::NillableDocumentArray(ref opt) => match opt {
                Some(arr) => {
                    if arr.is_empty() {
                        vec![NormalValue::Null]
                    } else {
                        arr.iter()
                            .map(|v| NormalValue::Document(Box::new(v.clone())))
                            .collect()
                    }
                }
                None => vec![NormalValue::Null],
            },

            NormalValue::NillableBoolElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Bool)
            }
            NormalValue::NillableIntElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Int)
            }
            NormalValue::NillableFloat64ElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Float64)
            }
            NormalValue::NillableFloat32ElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Float32)
            }
            NormalValue::NillableStringElementArray(ref arr) => {
                expand_nillable_element_array!(arr, String)
            }
            NormalValue::NillableBytesElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Bytes)
            }
            NormalValue::NillableTimeElementArray(ref arr) => {
                expand_nillable_element_array!(arr, Time)
            }
            NormalValue::NillableDocumentElementArray(ref arr) => {
                if arr.is_empty() {
                    vec![NormalValue::Null]
                } else {
                    arr.iter()
                        .map(|v| match v {
                            Some(doc) => NormalValue::Document(Box::new(doc.clone())),
                            None => NormalValue::Null,
                        })
                        .collect()
                }
            }
            _ => unreachable!(),
        }
    }

    fn deduplicate_array_values<T>(values: impl IntoIterator<Item = T>) -> Vec<T>
    where
        T: PartialEq,
    {
        let mut unique = Vec::new();
        for value in values {
            if !unique.contains(&value) {
                unique.push(value);
            }
        }
        unique
    }

    /// Compute Cartesian product of field value sets.
    ///
    /// Given `[[a, b], [x, y]]`, produces `[[a, x], [a, y], [b, x], [b, y]]`.
    pub(super) fn cartesian_product(sets: Vec<Vec<NormalValue>>) -> Vec<Vec<NormalValue>> {
        if sets.is_empty() {
            return vec![vec![]];
        }

        let mut result: Vec<Vec<NormalValue>> = vec![vec![]];

        for set in sets {
            let mut new_result = Vec::with_capacity(result.len() * set.len());
            for combo in &result {
                for val in &set {
                    let mut new_combo = combo.clone();
                    new_combo.push(val.clone());
                    new_result.push(new_combo);
                }
            }
            result = new_result;
        }

        result
    }
}
