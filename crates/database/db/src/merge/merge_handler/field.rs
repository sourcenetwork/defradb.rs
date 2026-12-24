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
        // A block names its own schema version. When this node holds that
        // version, even if it is inactive, its stored declaration is the one
        // that decides family and field compatibility. An unheld version can
        // only be judged against the active fallback declaration, where a
        // conflict may disappear once the block's own definition arrives.
        let systemstore = datastore.sibling(storage::namespace::Namespace::Systemstore);
        let exact_is_active = collection.as_ref().is_some_and(|collection| {
            collection.version_id() == field_delta.collection_version_id
                && !collection.schema().is_placeholder
        });
        let exact_schema = if exact_is_active {
            None
        } else {
            self.exact_collection_version(field_delta.collection_version_id, Some(&systemstore))
                .await?
                .filter(|schema| {
                    !schema.is_placeholder
                        && collection.as_ref().is_none_or(|collection| {
                            schema.collection_id == collection.collection_id()
                        })
                })
        };
        let exact_version_held = exact_is_active || exact_schema.is_some();
        let exact_declared = exact_schema
            .as_ref()
            .and_then(|schema| schema.field_by_name(field_delta.field_name));
        let active_declared = collection
            .as_ref()
            .and_then(|collection| collection.schema().field_by_name(field_delta.field_name));
        // The block's own held version decides which CRDT family and field
        // compatibility it claims. The active declaration is what an update is
        // applied under, so a block naming a field the active collection no
        // longer declares cannot silently land under the old field's name.
        let declared = if exact_schema.is_some() {
            exact_declared
        } else {
            active_declared
        };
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
                })
            }
            Err(error @ crdt::FieldCrdtError::MismatchedBlock { .. }) if !exact_version_held => {
                return Err(MergeError::MergeFailed(error.to_string()))
            }
            Err(error) => return Err(MergeError::UnsupportedDelta(error.to_string())),
        };

        if !crdt.replicates_ops() {
            let undeclared_field;
            let field = match active_declared {
                Some(field) => field,
                None => {
                    undeclared_field = undeclared(field_delta.field_name, crdt.ctype());
                    &undeclared_field
                }
            };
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

        // An operation on a field the block's held version declared but the
        // active collection has renamed or removed cannot apply under the
        // active layout. Dropping it would lose the update, so leave it
        // retryable. A state-based field above merges under its old name, so
        // a document written before the rename still syncs.
        if exact_declared.is_some() && active_declared.is_none() {
            return Err(MergeError::MissingMetadata(format!(
                "Field '{}' not found in collection",
                field_delta.field_name
            )));
        }

        // An operation is read as its field's kind declares it.
        let collection = collection.as_ref().ok_or_else(|| {
            MergeError::MissingMetadata(format!(
                "Collection not found for collection_version_id: {}",
                field_delta.collection_version_id
            ))
        })?;
        if let Some(tagged) = crdt.tagged() {
            debug_assert!(!standalone, "a tagged field block merges via its composite");
            // A held version's exact declaration decides the set element kind
            // check, while the active declaration would apply the operand.
            let field = declared.ok_or_else(|| {
                MergeError::MissingMetadata(format!(
                    "Field '{}' not found in collection",
                    field_delta.field_name
                ))
            })?;
            return self
                .merge_field_tagged(
                    datastore,
                    headstore,
                    cid,
                    tagged,
                    collection,
                    field,
                    exact_version_held,
                    &field_delta,
                    doc_short_id,
                    parents,
                    metadata,
                    reads,
                )
                .await;
        }
        let field = active_declared.ok_or_else(|| {
            MergeError::MissingMetadata(format!(
                "Field '{}' not found in collection",
                field_delta.field_name
            ))
        })?;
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
