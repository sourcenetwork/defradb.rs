//! Materialized document puts and field operands. Block CBOR stays unchanged.
use super::*;
use crdt::stored::{Part, StoredDocument, StoredField, StoredParts, ValueKind};
use document::FieldOp;
use rapidhash::RapidHashMap;
use storage::namespace::Namespace;

pub(crate) struct FieldOrder {
    pub(crate) priority: u64,
    pub(crate) raw_value: Option<Vec<u8>>,
    pub(crate) winner_digest: Option<[u8; 32]>,
}
pub(crate) type Priorities = RapidHashMap<String, FieldOrder>;

pub(crate) struct PreparedValue {
    bytes: Vec<u8>,
    custom: Vec<schema::CrdtName>,
    indexed: Option<Document>,
}

mod float;
pub(crate) use float::is_float_register;

pub(crate) fn same_register_field(a: &Document, b: &Document, field: &str) -> bool {
    match (a.get(field), b.get(field)) {
        (Some(left), Some(right)) => {
            let schema = if std::mem::discriminant(left) == std::mem::discriminant(right) {
                None
            } else {
                b.collection().field_by_name(field)
            };
            same_register(left, right, schema)
        }
        (None, None) => true,
        (Some(value), None) | (None, Some(value)) => {
            value.is_nil()
                && b.collection()
                    .field_by_name(field)
                    .is_some_and(|field| is_float_register(field) && field.kind.is_nillable())
        }
    }
}

// Chrono compares only the instant, but the stored timestamp includes
// its offset. Float votes distinguish -0.0 from +0.0 but not NaN payloads.
pub(crate) fn same_register(
    a: &NormalValue,
    b: &NormalValue,
    field: Option<&schema::FieldDescription>,
) -> bool {
    use NormalValue::*;
    let timestamp = |t: &chrono::DateTime<chrono::FixedOffset>| (*t, *t.offset());
    fn same(x: f64, y: f64) -> bool {
        x.to_bits() == y.to_bits() || (x.is_nan() && y.is_nan())
    }
    fn arrays<F>(x: &[F], y: &[F]) -> bool
    where
        F: Copy + Into<f64>,
    {
        x.len() == y.len() && x.iter().zip(y).all(|(&a, &b)| same(a.into(), b.into()))
    }
    fn nullable<F>(x: &[Option<F>], y: &[Option<F>]) -> bool
    where
        F: Copy + Into<f64>,
    {
        x.len() == y.len()
            && x.iter().zip(y).all(|(&a, &b)| match (a, b) {
                (Some(a), Some(b)) => same(a.into(), b.into()),
                (None, None) => true,
                _ => false,
            })
    }
    match field {
        Some(field) if is_float_register(field) => return float::same_vote(field, a, b),
        _ => {}
    }
    match (a, b) {
        (Time(a), Time(b)) => timestamp(a) == timestamp(b),
        (TimeArray(a), TimeArray(b)) => a.iter().map(timestamp).eq(b.iter().map(timestamp)),
        (NillableTimeElementArray(a), NillableTimeElementArray(b)) => {
            let key = |t: &Option<_>| t.as_ref().map(timestamp);
            a.iter().map(key).eq(b.iter().map(key))
        }
        (Json(a), Json(b)) => document::encoding::same_register_json(a, b),
        (JsonArray(a), JsonArray(b)) => document::encoding::same_register_json_array(a, b),
        (NillableFloat64(Some(a)), NillableFloat64(Some(b))) => same(*a, *b),
        (NillableFloat32(Some(a)), NillableFloat32(Some(b))) => same((*a).into(), (*b).into()),
        (NillableFloat64Array(Some(a)), NillableFloat64Array(Some(b))) => arrays(a, b),
        (NillableFloat32Array(Some(a)), NillableFloat32Array(Some(b))) => arrays(a, b),
        (Float64(a), Float64(b)) => same(*a, *b),
        (Float32(a), Float32(b)) => same((*a).into(), (*b).into()),
        (Float64Array(a), Float64Array(b)) => arrays(a, b),
        (Float32Array(a), Float32Array(b)) => arrays(a, b),
        (NillableFloat64ElementArray(a), NillableFloat64ElementArray(b)) => nullable(a, b),
        (NillableFloat32ElementArray(a), NillableFloat32ElementArray(b)) => nullable(a, b),
        // A typed JSON write can also materialize as a different variant.
        _ if std::mem::discriminant(a) != std::mem::discriminant(b) => {
            use crdt::FieldCrdt;
            let Some(field) =
                field.filter(|f| is_json_field(f) && f.crdt_type == schema::CType::LwwRegister)
            else {
                return false;
            };
            let register = crdt::field::LwwField;
            register.state(field, 0, a).is_ok_and(|left| {
                register
                    .state(field, 0, b)
                    .is_ok_and(|right| left.value == right.value)
            })
        }
        _ => a == b,
    }
}

fn field_crdt<'crdts>(
    crdts: &'crdts crdt::Crdts,
    field: &schema::FieldDescription,
) -> Result<crdt::CrdtRef<'crdts>> {
    crdts.field(field.crdt_type).ok_or_else(|| {
        Error::InvalidDocument(format!(
            "no CRDT for {} field {}",
            field.crdt_type, field.name
        ))
    })
}

pub(crate) fn is_json_field(field: &schema::FieldDescription) -> bool {
    matches!(field.kind, FieldKind::Scalar(kind) if kind.base_kind() == ScalarKind::NillableJson)
}

/// Live and historical replay accept the same pre-upgrade LWW blocks.
/// A value outside today's projection must still be one readable CBOR item.
pub(crate) fn replay_block_state(
    crdt: &dyn crdt::FieldCrdt,
    field: &schema::FieldDescription,
    delta: &defra_core::block::FieldDelta<'_>,
) -> std::result::Result<StoredField, crdt::FieldCrdtError> {
    match crdt.block_state(field, delta.priority, delta.data) {
        Err(error @ crdt::FieldCrdtError::Decode { .. })
            if crdt.ctype() == schema::CType::LwwRegister
                // An untyped float array can hold NaN, but JSON cannot.
                && !is_json_field(field) =>
        {
            let legacy = Part {
                name: &field.name,
                kind: ValueKind::Lww,
                priority: delta.priority,
                value: delta.data,
            };
            let value = crdt.materialize(legacy).ok_or(error)?;
            crdt::field::LwwField::stored(field.name.clone(), delta.priority, &value)
        }
        result => result,
    }
}

/// The state `field` stores at `priority`: the merged block bytes when a merge
/// resolved them, else the state of `value`.
fn field_value(
    crdts: &crdt::Crdts,
    field: &schema::FieldDescription,
    value: &NormalValue,
    priority: u64,
    order: Option<&FieldOrder>,
) -> Result<StoredField> {
    let crdt = field_crdt(crdts, field)?;
    let raw = order.and_then(|order| order.raw_value.as_deref());
    match (raw, order.and_then(|order| order.winner_digest)) {
        (Some(raw), Some(digest)) => {
            crdt::field::LwwField.stored_state_with_digest(field, priority, &digest, raw)
        }
        // These are the register winner's bytes, not a new block. A legacy
        // winner can be readable even when it cannot be projected today.
        (Some(raw), None) if field.crdt_type == schema::CType::LwwRegister => Ok(Part {
            name: &field.name,
            kind: ValueKind::Lww,
            priority,
            value: raw,
        }
        .to_field()),
        (Some(raw), None) => crdt.block_state(field, priority, raw),
        (None, _) => crdt.state(field, priority, value),
    }
    .map_err(|error| Error::InvalidDocument(error.to_string()))
}

/// The part a tagged field's put stores: `base`, the part already stored,
/// after the write's prepared operand. Without one, the part stands as it is,
/// or, with none stored, is the state of the field's value. `None` for a nil
/// value with nothing stored.
fn tagged_put(
    tagged: &dyn crdt::TaggedCrdt,
    field: &schema::FieldDescription,
    doc: &Document,
    priority: u64,
    base: Option<&StoredField>,
) -> Result<Option<StoredField>> {
    let invalid = |e: &dyn std::fmt::Display| Error::InvalidDocument(e.to_string());
    let base = base.filter(|part| part.name == field.name);
    let recorded = match base {
        Some(base) => !tagged
            .tags(field, base.part())
            .map_err(|e| invalid(&e))?
            .is_empty(),
        None => false,
    };
    let mut part = match (doc.pending_op(&field.name), base) {
        (Some(FieldOp::Operand { operand, .. }), base) => {
            let operand = crdt::field::tagged::decode_operand(operand)
                .ok_or_else(|| invalid(&"invalid prepared operand"))?;
            crdt::field::tagged::land(tagged, base, operand)
                .ok_or_else(|| invalid(&"a prepared operand does not land"))?
        }
        (_, Some(base)) if recorded => base.clone(),
        _ => {
            let value = doc.get(&field.name).unwrap_or(&NormalValue::Null);
            if value.is_nil() {
                return Ok(None);
            }
            tagged
                .state(field, priority, value)
                .map_err(|e| invalid(&e))?
        }
    };
    part.priority = priority;
    Ok(Some(part))
}

impl Collection {
    /// Read only the parts the indexes consume, through the same materializer
    /// as a reload. An operand leaves the other parts of a composite key in
    /// the transaction's base value, not in the caller's possibly stale patch.
    fn index_document(
        &self,
        indexes: &[&IndexDescription],
        ids: &parts::PartIds,
        projected: &StoredDocument,
        base: Option<&StoredParts<'_>>,
    ) -> Result<Option<Document>> {
        if indexes.is_empty() {
            return Ok(None);
        }
        let fields = indexes
            .iter()
            .flat_map(|index| &index.fields)
            .filter_map(|field| {
                let id = ids.get(&field.name)?;
                let part = projected
                    .fields
                    .get(id)
                    .map(StoredField::part)
                    .or_else(|| base?.fields.get(id).copied())?;
                Some((*id, part))
            })
            .collect();
        StoredParts { fields }
            .materialize(self.schema_arc(), &self.crdts)
            .map(Some)
            .ok_or_else(|| Error::InvalidDocument("invalid indexed document value".into()))
    }

    pub(crate) async fn put_document_value(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &Document,
        creating: bool,
        priorities: Option<&Priorities>,
    ) -> Result<()> {
        let prepared = self
            .prepare_document_value(datastore, doc_short_id, doc, creating, priorities, &[])
            .await?;
        self.store_prepared_value(datastore, doc_short_id, prepared)
            .await?;
        Ok(())
    }

    pub(super) async fn put_indexed_update(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &Document,
        priorities: Option<&Priorities>,
        indexes: &[&IndexDescription],
    ) -> Result<Option<Document>> {
        let prepared = self
            .prepare_document_value(datastore, doc_short_id, doc, false, priorities, indexes)
            .await?;
        self.store_prepared_value(datastore, doc_short_id, prepared)
            .await
    }

    pub(super) async fn prepare_document_value(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &Document,
        creating: bool,
        priorities: Option<&Priorities>,
        indexes: &[&IndexDescription],
    ) -> Result<PreparedValue> {
        if creating {
            doc.check_create_ops()?;
        }
        let Some(ids) = self.part_ids(datastore).await? else {
            // Low-level collection fixtures may bypass definition installation.
            let bytes = doc.to_cbor()?;
            let indexed = (!indexes.is_empty())
                .then(|| Document::from_cbor(&bytes, self.schema_arc()))
                .transpose()?;
            return Ok(PreparedValue {
                bytes,
                custom: Vec::new(),
                indexed,
            });
        };
        let heads = if creating {
            None
        } else {
            Some(
                crate::block::builder::DocHeadsSnapshot::load(
                    &datastore.sibling(Namespace::Headstore),
                    doc_short_id,
                )
                .await
                .map_err(|error| Error::InvalidDocument(error.to_string()))?,
            )
        };
        let carry_register = |field: &schema::FieldDescription| {
            field.crdt_type == schema::CType::LwwRegister
                && priorities.map_or_else(
                    || {
                        doc.get_field_value(&field.name)
                            .is_none_or(|value| !value.is_dirty())
                    },
                    |orders| !orders.contains_key(&field.name),
                )
        };
        let mut carried = Vec::new();
        let mut has_tagged = false;
        if !creating {
            for field in &self.def.fields {
                if carry_register(field) {
                    carried.extend(ids.get(&field.name).copied());
                } else if !has_tagged {
                    has_tagged = self
                        .crdts
                        .field(field.crdt_type)
                        .is_some_and(|crdt| crdt.tagged().is_some());
                }
            }
        }
        let mut previous = if !creating && self.def.proof_history {
            self.proof_parts(datastore, doc_short_id, &ids, priorities)
                .await?
        } else if !carried.is_empty() || has_tagged {
            // A concurrent write to a register we carry must invalidate the put.
            carried.sort_unstable();
            datastore
                .get_parts(&self.doc_key(doc_short_id), &carried)
                .await
                .map_err(Error::from)?
                .as_deref()
                .and_then(StoredDocument::decode)
        } else {
            None
        };
        let mut stored = StoredDocument::default();
        for field in &self.def.fields {
            let value = doc.get(&field.name).unwrap_or(&NormalValue::Null);
            let Some(crdt) = self.crdts.field(field.crdt_type) else {
                continue;
            };
            if value.is_nil() && self.crdts.is_unregistered(field.crdt_type) {
                continue;
            }
            let id = ids.get(&field.name).ok_or_else(|| {
                Error::InvalidDocument(format!("missing part ID for {}", field.name))
            })?;
            let priority_of = |field: &schema::FieldDescription| {
                priorities
                    .and_then(|values| values.get(&field.name).map(|order| order.priority))
                    .unwrap_or_else(|| {
                        heads
                            .as_ref()
                            .map(|heads| heads.field_max_priority(&field.name))
                            .unwrap_or(1)
                    })
            };
            if let Some(tagged) = crdt.tagged() {
                let base = previous
                    .as_ref()
                    .and_then(|previous| previous.fields.get(id));
                if let Some(part) = tagged_put(tagged, field, doc, priority_of(field), base)? {
                    stored.fields.insert(*id, part);
                }
                continue;
            }
            if value.is_nil() && crdt.replicates_ops() {
                continue;
            }
            let order = priorities.and_then(|values| values.get(&field.name));
            // A projection is not a proof winner. Take the intact part before
            // ordinary register comparisons can consume and reject it.
            if self.def.proof_history && order.is_none() {
                if let Some(old) = previous
                    .as_mut()
                    .and_then(|previous| previous.fields.remove(id))
                {
                    stored.fields.insert(*id, old);
                    continue;
                }
                if value.is_nil() {
                    continue;
                }
                return Err(Error::InvalidDocument(
                    "proof field is missing its winner CID".into(),
                ));
            }
            // A structural put carries unwritten registers, including their
            // original priority and any pre-schema spelling. Without a write
            // set a clean field may still be a replacement (e.g. a lens).
            if let Some(part) = previous
                .as_mut()
                .filter(|_| carry_register(field))
                .and_then(|previous| previous.fields.remove(id))
                .filter(|part| {
                    part.name == field.name
                        && matches!(part.kind, ValueKind::Lww | ValueKind::LwwCid)
                })
                .filter(|part| {
                    priorities.is_some()
                        || part
                            .part()
                            .materialize_for(&*crdt, crdt::stored::PartSchema::Field(field))
                            .is_some_and(|stored| {
                                let loaded =
                                    document::encoding::retype_stored_value(stored, &field.kind);
                                same_register(&loaded, value, Some(field))
                            })
                })
            {
                stored.fields.insert(*id, part);
                continue;
            }
            let priority = priority_of(field);
            stored.fields.insert(
                *id,
                field_value(&self.crdts, field, value, priority, order)?,
            );
        }
        let bytes = stored
            .encode()
            .ok_or_else(|| Error::InvalidDocument("invalid local document value".into()))?;
        let custom =
            crate::database::stored_crdts::custom(stored.fields.values().map(|field| field.kind));
        let indexed = self.index_document(indexes, &ids, &stored, None)?;
        Ok(PreparedValue {
            bytes,
            custom,
            indexed,
        })
    }

    /// The stored parts of a `@proofHistory` document, under this version's
    /// part IDs. A field without a fresh winner CID keeps its stored part, so
    /// a concurrent write to one of those must invalidate the put. A document
    /// stored at another version has that version's part IDs; its parts are
    /// matched by field name.
    async fn proof_parts(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        ids: &super::parts::PartIds,
        priorities: Option<&Priorities>,
    ) -> Result<Option<StoredDocument>> {
        let key = self.doc_key(doc_short_id);
        let version = self.load_version(datastore, doc_short_id).await?;
        let bytes = if version.as_deref() == Some(self.version_id()) {
            let mut carried: Vec<u32> = self
                .def
                .fields
                .iter()
                .filter(|field| priorities.is_none_or(|orders| !orders.contains_key(&field.name)))
                .filter_map(|field| ids.get(&field.name).copied())
                .collect();
            carried.sort_unstable();
            datastore.get_parts(&key, &carried).await
        } else {
            datastore.get(&key).await
        }
        .map_err(Error::from)?;
        Ok(bytes
            .as_deref()
            .and_then(StoredDocument::decode)
            .map(|mut stored| {
                stored.fields = std::mem::take(&mut stored.fields)
                    .into_values()
                    .filter_map(|part| Some((*ids.get(&part.name)?, part)))
                    .collect();
                stored
            }))
    }

    pub(super) async fn store_prepared_value(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        prepared: PreparedValue,
    ) -> Result<Option<Document>> {
        crate::database::stored_crdts::record(datastore, prepared.custom).await?;
        datastore
            .set(&self.doc_key(doc_short_id), &prepared.bytes)
            .await?;
        Ok(prepared.indexed)
    }

    /// Materialize CRDT-resolved values through operands when the schema is
    /// unchanged. Integer mirror differences are exact modulo 2^64. Floating
    /// point subtraction cannot reconstruct an exact delta, so those repairs
    /// retain a validated put instead of silently changing rounding.
    pub(crate) async fn merge_resolved_document_value(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &Document,
        priorities: &Priorities,
    ) -> Result<bool> {
        if self.load_version(datastore, doc_short_id).await?.as_deref() != Some(self.version_id()) {
            return Ok(false);
        }
        let Some(ids) = self.part_ids(datastore).await? else {
            return Ok(false);
        };
        // The merge already read the document's declared parts. Check that
        // this value can take an operand without changing the resolved winner.
        let key = self.doc_key(doc_short_id);
        let Some(bytes) = datastore.get_parts(&key, &[]).await.map_err(Error::from)? else {
            return Ok(false);
        };
        let Some(stored) = StoredParts::decode(&bytes) else {
            return Ok(false);
        };
        let mut parts = StoredDocument::default();
        for field in &self.def.fields {
            // An operation reaches the value as its own operand, except a
            // causal one, whose merged value is given whole.
            if self
                .crdts
                .field(field.crdt_type)
                .is_none_or(|crdt| crdt.replicates_ops() && crdt.causal().is_none())
            {
                continue;
            }
            let Some(order) = priorities.get(&field.name) else {
                continue;
            };
            let Some(id) = ids.get(&field.name) else {
                return Ok(false);
            };
            let old = stored.fields.get(id);
            let value = doc.get(&field.name).unwrap_or(&NormalValue::Null);
            let resolved = field_value(&self.crdts, field, value, order.priority, Some(order))?;
            if let Some(old) = old {
                if old.name != resolved.name || old.kind != resolved.kind {
                    return Ok(false);
                }
                // An equal-priority legacy spelling (e.g. an array Blob)
                // can outrank the winner only in the schema-blind fold.
                // Use the validated put path for this structural repair.
                if old.kind == ValueKind::Lww
                    && old.priority == resolved.priority
                    && old.value > resolved.value.as_slice()
                    && (field.kind.is_relation()
                        || !field_crdt(&self.crdts, field)?
                            .block_state(field, old.priority, old.value)
                            .is_ok_and(|part| part.value > resolved.value))
                {
                    return Ok(false);
                }
            }
            parts.fields.insert(*id, resolved);
        }
        if !parts.fields.is_empty() {
            let operand = storage::merge::document_parts(&parts).ok_or_else(|| {
                Error::InvalidDocument("invalid resolved document operand".into())
            })?;
            let crdts = crate::database::stored_crdts::custom(
                parts.fields.values().map(|field| field.kind),
            );
            crate::database::stored_crdts::record(datastore, crdts)
                .await
                .map_err(Error::from)?;
            datastore.merge(&key, &operand).await.map_err(Error::from)?;
        }
        Ok(true)
    }

    /// The document as this transaction sees it, read without validation.
    /// Only for values no decision rests on, such as the result of a blind
    /// counter increment.
    pub(crate) async fn read_document_unvalidated(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
    ) -> Result<Option<Document>> {
        datastore
            .get_parts(&self.doc_key(doc_short_id), &[])
            .await
            .map_err(Error::from)?
            .map(|bytes| {
                crdt::stored::document_from_storage(&bytes, self.schema_arc(), &self.crdts)
                    .map_err(Error::from)
            })
            .transpose()
    }

    /// The stored state of `field`, read without validation: for a tagged
    /// field, whose writes and merges decide nothing on it.
    pub(crate) async fn read_part_unvalidated(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        field: &str,
    ) -> Result<Option<StoredField>> {
        Ok(datastore
            .get_parts(&self.doc_key(doc_short_id), &[])
            .await
            .map_err(Error::from)?
            .as_deref()
            .and_then(StoredParts::decode)
            .and_then(|stored| stored.fields.into_values().find(|part| part.name == field))
            .map(Part::to_field))
    }

    /// Write a local update's changed fields as one operand, each at the
    /// priority its new block takes: one above the field's heads in `heads`,
    /// the snapshot the update builds its blocks from.
    pub(super) async fn merge_local_document_value(
        &self,
        datastore: &NamespaceView,
        doc_short_id: u64,
        doc: &Document,
        modified: &rapidhash::RapidHashSet<String>,
        heads: &crate::block::builder::DocHeadsSnapshot,
        indexes: &[&IndexDescription],
    ) -> Result<Option<Document>> {
        let key = self.doc_key(doc_short_id);
        let ids = self.part_ids(datastore).await?;
        let bytes = datastore.get_parts(&key, &[]).await.map_err(Error::from)?;
        let stored = bytes.as_deref().and_then(StoredParts::decode);
        let priorities: Priorities = modified
            .iter()
            .map(|name| {
                Ok((
                    name.clone(),
                    FieldOrder {
                        priority: crate::block::builder::next_block_priority(
                            heads.field_max_priority(name),
                        )
                        .ok_or_else(|| Error::InvalidDocument("field priority overflow".into()))?,
                        raw_value: None,
                        winner_digest: None,
                    },
                ))
            })
            .collect::<Result<_>>()?;
        let (Some(ids), Some(stored)) = (ids, stored) else {
            return self
                .put_indexed_update(datastore, doc_short_id, doc, Some(&priorities), indexes)
                .await;
        };
        if self.load_version(datastore, doc_short_id).await?.as_deref() != Some(self.version_id()) {
            return self
                .put_indexed_update(datastore, doc_short_id, doc, Some(&priorities), indexes)
                .await;
        }
        let mut parts = StoredDocument::default();
        for field in &self.def.fields {
            if !modified.contains(&field.name) {
                continue;
            }
            let id = ids.get(&field.name).ok_or_else(|| {
                Error::InvalidDocument(format!("missing part ID for {}", field.name))
            })?;
            let priority = priorities[&field.name].priority;
            if let Some(FieldOp::Operand { operand, .. }) = doc.pending_op(&field.name) {
                let mut part = crdt::field::tagged::decode_operand(operand)
                    .ok_or_else(|| Error::InvalidDocument("invalid prepared operand".into()))?;
                part.priority = priority;
                parts.fields.insert(*id, part);
                continue;
            }
            let current = doc.get(&field.name).unwrap_or(&NormalValue::Null);
            let write = field_crdt(&self.crdts, field)?.write(current, doc.pending_op(&field.name));
            if !write.merges {
                // A write with no operand form, such as an absolute counter
                // replacement, is structural: the document value is put whole.
                return self
                    .put_indexed_update(datastore, doc_short_id, doc, Some(&priorities), indexes)
                    .await;
            }
            parts.fields.insert(
                *id,
                field_value(&self.crdts, field, write.data, priority, None)?,
            );
        }
        // An operand must name each part as the stored value does; a schema
        // transition is a put above, never an operand. Each part's merge must
        // also take it on the stored value: the store stages and commits an
        // operand unchecked, so one the merge refuses would fail every read
        // that folds it. Apply it to just the changed parts and use that
        // result for indexing, not the operand or the caller's input.
        let refused = || {
            Error::InvalidDocument(
                "document part identity changed without a schema transition".into(),
            )
        };
        if !parts
            .fields
            .iter()
            .all(|(id, part)| stored.admits(*id, part.part()))
        {
            return Err(refused());
        }
        if parts.fields.is_empty() {
            return self.index_document(indexes, &ids, &parts, Some(&stored));
        }
        let operand = storage::merge::document_parts(&parts)
            .ok_or_else(|| Error::InvalidDocument("invalid document operand".into()))?;
        let crdts =
            crate::database::stored_crdts::custom(parts.fields.values().map(|field| field.kind));
        let mut projected = StoredDocument::default();
        for (id, part) in &parts.fields {
            if let Some(base) = stored.fields.get(id) {
                projected
                    .fields
                    .insert(*id, base.to_merge_state(part.value.len()));
            }
        }
        projected.apply(parts, &self.crdts).ok_or_else(refused)?;
        let indexed = self.index_document(indexes, &ids, &projected, Some(&stored))?;
        crate::database::stored_crdts::record(datastore, crdts)
            .await
            .map_err(Error::from)?;
        datastore.merge(&key, &operand).await.map_err(Error::from)?;
        Ok(indexed)
    }
}

#[cfg(test)]
#[path = "../../tests/collection/proof_carry.rs"]
mod proof_carry;

#[cfg(test)]
mod proof_history_tests {
    use super::*;

    #[test]
    fn proof_field_order_materializes_the_value_and_preserves_its_winner_digest() {
        let crdts = crdt::Crdts::default();
        let field = schema::FieldDescription::new(
            "1",
            "title",
            schema::FieldKind::string(),
            schema::CType::LwwRegister,
        );
        let order = FieldOrder {
            priority: 3,
            raw_value: Some(b"aa".to_vec()),
            winner_digest: Some([42; 32]),
        };
        let value = NormalValue::String("a".into());
        let stored = field_value(&crdts, &field, &value, order.priority, Some(&order)).unwrap();
        assert_eq!(stored.materialize(&crdts), Some(value));
        assert_eq!(
            crdt::field::LwwField::winner_digest(stored.part()),
            Some(&[42; 32])
        );
    }

    #[test]
    fn proof_relation_field_keeps_canonical_bytes_that_resemble_a_wire_envelope() {
        let crdts = crdt::Crdts::default();
        let field = schema::FieldDescription::new(
            "1",
            "rel",
            schema::FieldKind::relation("bafytarget", false),
            schema::CType::LwwRegister,
        );
        let json = serde_json::json!({
            "values": {"a": {"crdt_type": 1, "value": "x"}}
        });
        let value = NormalValue::Json(json.clone());
        let item = document::encoding::register_json_to_cbor(&json).unwrap();
        let mut raw = Vec::new();
        ciborium::into_writer(&item, &mut raw).unwrap();
        let order = FieldOrder {
            priority: 3,
            raw_value: Some(raw.clone()),
            winner_digest: Some([42; 32]),
        };
        let stored = field_value(&crdts, &field, &value, order.priority, Some(&order)).unwrap();
        assert_eq!(stored.materialize(&crdts), Some(value));
        assert_eq!(&stored.value[..32], &[42; 32]);
        assert_eq!(&stored.value[32..], raw.as_slice());
    }
}
