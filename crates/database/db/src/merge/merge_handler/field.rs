//! One field block merged into its document, whichever CRDT wrote it. A state
//! joins the field's register ([`field_state`](super::field_state)); an
//! operation applies to the document value exactly once
//! ([`field_ops`](super::field_ops)), or, for a causal type, in its parent
//! version ([`field_causal`](super::field_causal)), or, for a tagged type, to
//! the operations its block had seen ([`field_tagged`](super::field_tagged)).
use super::*;
use crate::collection::value::FieldOrder;

/// What merging one field block did.
pub struct FieldMergeResult {
    pub(crate) applied: bool,
    /// The field's merged value, for document reconstruction.
    pub(crate) value: Option<NormalValue>,
    /// A state's merged priority and bytes, which the document value stores as
    /// they are; `None` for an operation, which reached the document value as
    /// its own operand.
    pub(crate) order: Option<FieldOrder>,
    /// A standalone operation that found no stored value it can be an operand
    /// on: it changed nothing, and its composite applies it.
    pub(crate) deferred: bool,
    /// An operand the composite's whole put of the document value lands, for
    /// a tagged type merged onto a value on another schema version: its state
    /// is not a function of its value.
    pub(crate) op: Option<document::FieldOp>,
    /// The custom CRDT type of a block this node lacks: the block changed
    /// nothing, and its composite parks it.
    pub(crate) parked: Option<schema::CrdtName>,
    /// A state that lost to a different register value. Materializing that
    /// winner may still repair the document. A repeat is not superseded.
    pub(crate) superseded: bool,
    /// The value is already in the active collection's representation, even
    /// though the block named another version. Its composite must store it
    /// there instead of running the migration again.
    pub(crate) active_result: bool,
    /// The schema version the composite stores the document under when that is
    /// not the version its block names.
    pub(crate) lands_on: Option<String>,
}

impl FieldMergeResult {
    /// True when the block changed the field rather than lost or repeated.
    pub fn applied(&self) -> bool {
        self.applied
    }

    /// The field's value after the merge, as the merging transaction sees it.
    pub fn value(&self) -> Option<&NormalValue> {
        self.value.as_ref()
    }

    /// Whether the block carried an operation, which the blockstore must
    /// record as merged so no ingest path applies it again.
    pub(crate) fn replicated_op(&self) -> bool {
        self.order.is_none() && !self.deferred
    }
}

/// The declaration a field the block's collection does not declare merges
/// under: an untyped field of the CRDT that wrote the block.
fn undeclared(name: &str, ctype: CType) -> FieldDescription {
    FieldDescription::new("", name, FieldKind::Scalar(ScalarKind::None), ctype)
}

impl DbMergeHandler {
    /// Merge one standalone field block within the caller's transaction,
    /// through the CRDT that wrote it. An operation on a document with no
    /// value on the block's schema version is deferred to its composite.
    #[allow(clippy::too_many_arguments)]
    pub async fn merge_field_in_txn(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        cid: &Cid,
        delta: &CrdtDelta,
        fallback_collection_id: Option<&str>,
        doc_id_str: &str,
        doc_short_id: u64,
    ) -> crate::Result<FieldMergeResult> {
        self.merge_field_in_txn_merge(
            datastore,
            headstore,
            cid,
            delta,
            fallback_collection_id,
            doc_id_str,
            doc_short_id,
        )
        .await
        .map_err(crate::Error::from)
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn merge_field_in_txn_merge(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        cid: &Cid,
        delta: &CrdtDelta,
        fallback_collection_id: Option<&str>,
        doc_id_str: &str,
        doc_short_id: u64,
    ) -> std::result::Result<FieldMergeResult, MergeError> {
        let result = self
            .merge_field_delta_in_txn(
                datastore,
                headstore,
                cid,
                delta,
                fallback_collection_id,
                doc_id_str,
                doc_short_id,
                None,
                None,
                &mut super::block_reads::BlockReads::default(),
                true,
            )
            .await?;
        // A standalone field block changes the document's value without
        // moving its composite heads, so the head commit's note misses it.
        if result.applied && !result.deferred {
            self.note_field_merge(headstore, doc_id_str, doc_short_id)
                .await
                .map_err(MergeError::from_storage_boundary)?;
        }
        Ok(result)
    }

    /// Notes a document a standalone field block changed for its
    /// collection's sync queries. The document's collection never changes,
    /// so its reference is read unvalidated.
    async fn note_field_merge(
        &self,
        headstore: &NamespaceView,
        doc_id_str: &str,
        doc_short_id: u64,
    ) -> crate::Result<()> {
        let systemstore = headstore.sibling(storage::namespace::Namespace::Systemstore);
        let Some(doc_ref) = crate::docid::map::peek_doc_ref(&systemstore, doc_id_str).await? else {
            return Ok(());
        };
        let note = crate::sync_query::NoteTo {
            collection_root_id: doc_ref.collection_short_id,
            requests: Some(&self.db.owed.requests),
        };
        crate::sync_query::note(headstore, note, doc_short_id).await
    }

    /// [`merge_field_in_txn`](Self::merge_field_in_txn), or with `standalone`
    /// false, for a block of a composite merge, sharing its block reads;
    /// `parents` are the block's own, when the caller has decoded it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn merge_field_delta_in_txn(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        cid: &Cid,
        delta: &CrdtDelta,
        fallback_collection_id: Option<&str>,
        doc_id_str: &str,
        doc_short_id: u64,
        parents: Option<&[Cid]>,
        metadata: Option<&BlockMetadata<'_>>,
        reads: &mut super::block_reads::BlockReads,
        standalone: bool,
    ) -> std::result::Result<FieldMergeResult, MergeError> {
        let Some(field_delta) = delta.field() else {
            return Err(MergeError::UnsupportedDelta(format!(
                "not a field delta: {:?}",
                std::mem::discriminant(delta)
            )));
        };
        if field_delta.priority == u64::MAX {
            return Err(MergeError::UnadvanceablePriority);
        }
        tracing::debug!(
            cid = %cid,
            field_name = %field_delta.field_name,
            priority = field_delta.priority,
            "Merging field delta in transaction"
        );
        let collection = self
            .block_collection(field_delta.collection_version_id, fallback_collection_id)
            .await?;
        let active_declared = collection
            .as_ref()
            .and_then(|collection| collection.schema().field_by_name(field_delta.field_name));
        // A set block is judged by the declaration of the version that wrote
        // it when this node holds that version. A version it does not hold is
        // judged by the active declaration, where a conflict can disappear
        // once the block's own definition arrives.
        let set_version = if matches!(delta, CrdtDelta::Set(_)) {
            let systemstore = datastore.sibling(storage::namespace::Namespace::Systemstore);
            self.exact_collection_version(field_delta.collection_version_id, Some(&systemstore))
                .await?
                .filter(|schema| {
                    !schema.is_placeholder
                        && collection.as_ref().is_none_or(|collection| {
                            schema.collection_id == collection.collection_id()
                        })
                })
        } else {
            None
        };
        let declared = match &set_version {
            Some(schema) => schema.field_by_name(field_delta.field_name),
            None => active_declared,
        };
        // A relation is declared with no CRDT type. For a set block that is a
        // field of another type, not one nothing is known about.
        if let (CrdtDelta::Set(_), Some(field)) = (delta, declared) {
            if field.crdt_type == CType::None {
                let error = crdt::FieldCrdtError::MismatchedBlock {
                    field: field.name.clone(),
                    declared: CType::None,
                    block: "set",
                }
                .to_string();
                return Err(if set_version.is_some() {
                    MergeError::UnsupportedDelta(error)
                } else {
                    MergeError::MergeFailed(error)
                });
            }
        }
        let crdt = match self
            .db
            .crdts()
            .delta(delta, declared.map_or(CType::None, |field| field.crdt_type))
        {
            Ok(crdt) => crdt,
            Err(crdt::FieldCrdtError::Unregistered { crdt }) => {
                return Ok(FieldMergeResult {
                    applied: false,
                    value: None,
                    order: None,
                    deferred: true,
                    op: None,
                    parked: Some(crdt),
                    superseded: false,
                    active_result: false,
                    lands_on: None,
                })
            }
            Err(error @ crdt::FieldCrdtError::MismatchedBlock { .. })
                if matches!(delta, CrdtDelta::Set(_)) && set_version.is_none() =>
            {
                return Err(MergeError::MergeFailed(error.to_string()))
            }
            Err(error) => return Err(MergeError::UnsupportedDelta(error.to_string())),
        };

        if !crdt.replicates_ops() {
            let undeclared_field;
            let field = match declared {
                Some(field) => field,
                None => {
                    undeclared_field = undeclared(field_delta.field_name, crdt.ctype());
                    &undeclared_field
                }
            };
            if declared.is_some_and(|field| field.kind.is_blob()) {
                super::blob_seal::record_seal(datastore, field_delta.data).await?;
            }
            return self
                .merge_field_state(
                    datastore,
                    headstore,
                    crdt,
                    field,
                    &field_delta,
                    collection.as_ref(),
                    doc_id_str,
                    doc_short_id,
                    reads,
                )
                .await;
        }

        // An operation is read as its field's kind declares it.
        let collection = collection.as_ref().ok_or_else(|| {
            MergeError::MissingMetadata(format!(
                "Collection not found for collection_version_id: {}",
                field_delta.collection_version_id
            ))
        })?;
        let missing = || {
            MergeError::MissingMetadata(format!(
                "Field '{}' not found in collection",
                field_delta.field_name
            ))
        };
        let field = declared.ok_or_else(missing)?;
        if let Some(tagged) = crdt.tagged() {
            debug_assert!(!standalone, "a tagged field block merges via its composite");
            // The active version renamed, removed or redeclared the field, so
            // it has no place to land. A block that can never land is still
            // refused for good.
            if !active_declared.is_some_and(|active| {
                active.crdt_type == field.crdt_type && active.kind == field.kind
            }) {
                tagged
                    .effect(
                        field,
                        None,
                        field_delta.data,
                        &[],
                        field_delta.priority,
                        &|_| true,
                    )
                    .map_err(|error| {
                        Self::tagged_effect_error(field, set_version.is_some(), error)
                    })?;
                return Err(missing());
            }
            return self
                .merge_field_tagged(
                    datastore,
                    headstore,
                    cid,
                    tagged,
                    collection,
                    field,
                    set_version.is_some(),
                    &field_delta,
                    doc_short_id,
                    parents,
                    metadata,
                    reads,
                )
                .await;
        }
        if let Some(causal) = crdt.causal() {
            return self
                .merge_field_causal(
                    datastore,
                    headstore,
                    cid,
                    crdt,
                    causal,
                    collection,
                    field,
                    &field_delta,
                    doc_id_str,
                    doc_short_id,
                    parents,
                    metadata,
                    reads,
                )
                .await;
        }
        self.apply_field_op_once(
            datastore,
            headstore,
            cid,
            crdt,
            collection,
            field,
            &field_delta,
            doc_short_id,
            standalone,
        )
        .await
    }
}
