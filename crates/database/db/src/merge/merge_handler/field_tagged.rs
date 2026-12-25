//! A tagged field's merge ([`crdt::TaggedCrdt`]): a block's operand acts only
//! on the operations its block had seen, so it lands blind on the stored
//! state, which is read without validation, and concurrent merges commute.
//! A block whose parents are the field's heads has seen every operation the
//! state records. Any other block walks down its own ancestors, highest
//! priority first, until every recorded operation is found among them or has
//! a higher priority than every block left to visit, which no ancestor can
//! match.
use std::collections::BTreeSet;

use super::*;
use crdt::field::tagged::{encode_operand, land, Tag};
use crdt::TaggedCrdt;
use defra_core::block::FieldDelta;
use document::FieldOp;

use super::field::FieldMergeResult;

impl DbMergeHandler {
    /// Merge the block `cid` of the tagged `field` into its stored state. A
    /// block published before, among the field's heads, or whose operation
    /// the state records, changes nothing. The operand lands on the field's part of the document
    /// value; a value on another schema version is rewritten whole by the
    /// block's composite, which takes the operand. A tagged block always
    /// merges through its composite, never standalone.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn merge_field_tagged(
        &self,
        datastore: &mut NamespaceView,
        headstore: &NamespaceView,
        cid: &Cid,
        tagged: &dyn TaggedCrdt,
        collection: &Collection,
        field: &FieldDescription,
        exact_version_held: bool,
        delta: &FieldDelta<'_>,
        doc_short_id: u64,
        parents: Option<&[Cid]>,
        metadata: Option<&BlockMetadata<'_>>,
        reads: &mut super::block_reads::BlockReads,
    ) -> std::result::Result<FieldMergeResult, MergeError> {
        let failed = |error: crdt::FieldCrdtError| MergeError::MergeFailed(error.to_string());
        let target =
            super::field_ops::op_target(datastore, collection, doc_short_id, field).await?;
        let lands_on = if tagged.ctype() == schema::CType::Set {
            self.set_lands_on(
                datastore,
                collection,
                target.is_some(),
                exact_version_held,
                doc_short_id,
            )
            .await?
        } else {
            None
        };
        let state = collection
            .read_part_unvalidated(datastore, doc_short_id, &field.name)
            .await
            .map_err(MergeError::Database)?;
        let mut heads: Vec<Cid> = reads
            .heads(headstore, doc_short_id)
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?
            .live()
            .filter_map(|(name, _)| crate::block::heads::document::parse_name(name))
            .filter(|(name, _)| *name == field.name)
            .map(|(_, head)| head)
            .collect();
        heads.sort_unstable();
        let mut parents = match parents {
            Some(parents) => parents.to_vec(),
            None => self.stored_block(cid).await?.heads.unwrap_or_default(),
        };
        parents.sort_unstable();
        let parent_ids: Vec<Vec<u8>> = parents.iter().map(Cid::to_bytes).collect();
        let id = tagged.op_id(delta.priority, &parent_ids, delta.data);
        let tags = match &state {
            Some(state) => tagged.tags(field, state.part()).map_err(failed)?,
            None => Vec::new(),
        };
        let current = |state: Option<&crdt::stored::StoredField>| {
            state.and_then(|state| tagged.materialize(state.part()))
        };
        // A block merged before keeps its published priority entry after a
        // later block drops its tags from the state. Validated, as in
        // `publish`, so two first deliveries of one block never both apply.
        let entry = storage::keys::HeadstorePriorityKey::new(doc_short_id, delta.priority, *cid);
        let published = headstore
            .get(&entry.bytes())
            .await
            .map_err(|e| MergeError::Storage(e.to_string()))?
            .as_deref()
            == Some(crate::block::heads::document::PUBLISHED);
        if published || heads.contains(cid) || tags.iter().any(|tag| tag.id == id) {
            return Ok(FieldMergeResult {
                applied: false,
                value: current(state.as_ref()),
                order: None,
                deferred: false,
                op: None,
                parked: None,
                superseded: false,
                active_result: false,
                lands_on,
            });
        }
        let part = state.as_ref().map(|state| state.part());
        let operand = if parents == heads || !tagged.needs_past() {
            tagged.effect(field, part, delta.data, &id, delta.priority, &|_| true)
        } else {
            let past = self
                .tagged_past(&parents, tags, tagged, field, metadata)
                .await?;
            tagged.effect(field, part, delta.data, &id, delta.priority, &|tag| {
                past.contains(tag)
            })
        }
        .map_err(|error| Self::tagged_effect_error(field, exact_version_held, error))?;
        let landed = land(tagged, state.as_ref(), operand.clone()).ok_or_else(|| {
            MergeError::MergeFailed(format!("invalid operand on '{}'", field.name))
        })?;
        let op = match target {
            Some(part) => {
                let bytes =
                    storage::merge::document_part(part, operand.part()).ok_or_else(|| {
                        MergeError::MergeFailed(format!("invalid operand on '{}'", field.name))
                    })?;
                crate::database::stored_crdts::record(
                    datastore,
                    crate::database::stored_crdts::custom([operand.kind]),
                )
                .await
                .map_err(|e| MergeError::Storage(e.to_string()))?;
                datastore
                    .merge(&collection.doc_key(doc_short_id), &bytes)
                    .await
                    .map_err(|e| MergeError::Storage(e.to_string()))?;
                None
            }
            None => Some(FieldOp::Operand {
                data: delta.data.to_vec(),
                operand: encode_operand(&operand).ok_or_else(|| {
                    MergeError::MergeFailed(format!("invalid operand on '{}'", field.name))
                })?,
            }),
        };
        Ok(FieldMergeResult {
            applied: true,
            value: current(Some(&landed)),
            order: None,
            deferred: false,
            op,
            parked: None,
            superseded: false,
            active_result: false,
            lands_on,
        })
    }

    /// The version a set block leaves its document on, `None` for the block's
    /// own. A document on the active version stays there: the operand landed on
    /// it, and the block's version may lack its other fields. A version this
    /// node does not hold has no layout to keep the set's state in, so the
    /// document stays on the version it is stored under, or takes the active
    /// one.
    async fn set_lands_on(
        &self,
        datastore: &NamespaceView,
        collection: &Collection,
        on_active: bool,
        block_version_held: bool,
        doc_short_id: u64,
    ) -> std::result::Result<Option<String>, MergeError> {
        let active = || Some(collection.version_id().to_string());
        if on_active {
            return Ok(active());
        }
        if block_version_held {
            return Ok(None);
        }
        let Some(stored) = collection
            .load_version(datastore, doc_short_id)
            .await
            .map_err(MergeError::Database)?
        else {
            return Ok(active());
        };
        let systemstore = datastore.sibling(storage::namespace::Namespace::Systemstore);
        let held = self
            .exact_collection_version(&stored, Some(&systemstore))
            .await?
            .is_some_and(|schema| {
                !schema.is_placeholder && schema.collection_id == collection.collection_id()
            });
        Ok(if held { Some(stored) } else { active() })
    }

    /// How a block's refused operand is answered. A block whose own operations
    /// are invalid is never retried: the same bytes fail identically on every
    /// replay. A declaration conflict is only intrinsic when the field's exact
    /// schema version is held; a fallback declaration may differ until the
    /// block's version arrives.
    pub(super) fn tagged_effect_error(
        field: &FieldDescription,
        exact_version_held: bool,
        error: crdt::FieldCrdtError,
    ) -> MergeError {
        match error {
            crdt::FieldCrdtError::Core(defra_core::Error::JsonPathTooDeep { .. })
            | crdt::FieldCrdtError::InvalidSetInput(_) => {
                MergeError::BlockDecode(format!("field '{}': {error}", field.name))
            }
            crdt::FieldCrdtError::InvalidSetBlock { .. } => {
                MergeError::BlockDecode(error.to_string())
            }
            crdt::FieldCrdtError::InvalidSetDeclaration(_) if !exact_version_held => {
                MergeError::MergeFailed(error.to_string())
            }
            crdt::FieldCrdtError::InvalidSetDeclaration(_) => {
                MergeError::BlockDecode(format!("field '{}': {error}", field.name))
            }
            error => MergeError::MergeFailed(error.to_string()),
        }
    }

    /// The IDs, among `tags`, of the operations made below `parents`: the walk
    /// goes down from `parents`, highest priority first, until no block left
    /// could have made one.
    async fn tagged_past(
        &self,
        parents: &[Cid],
        tags: Vec<Tag>,
        tagged: &dyn TaggedCrdt,
        field: &FieldDescription,
        metadata: Option<&BlockMetadata<'_>>,
    ) -> std::result::Result<RapidHashSet<Vec<u8>>, MergeError> {
        let mut unresolved: BTreeSet<Tag> = tags.into_iter().collect();
        let mut past = RapidHashSet::default();
        let mut seen: RapidHashSet<Cid> = RapidHashSet::default();
        let mut waiting: BTreeSet<(u64, Cid)> = BTreeSet::new();
        for parent in parents {
            if seen.insert(*parent) {
                let block = self.stored_block(parent).await?;
                waiting.insert((block.delta.priority(), *parent));
            }
        }
        while let Some((priority, next)) = waiting.pop_last() {
            if unresolved
                .first()
                .is_none_or(|lowest| lowest.priority > priority)
            {
                break;
            }
            let block = self.stored_block(&next).await?;
            let block_parents = block.heads.clone().unwrap_or_default();
            let writer = block
                .delta
                .field()
                .and_then(|_| self.db.crdts().delta(&block.delta, field.crdt_type).ok());
            if writer.is_some_and(|writer| writer.tagged().is_some()) {
                let data = self.block_data(&block, metadata).await?;
                let parent_ids: Vec<Vec<u8>> = block_parents.iter().map(Cid::to_bytes).collect();
                let id = tagged.op_id(block.delta.priority(), &parent_ids, &data);
                unresolved.retain(|tag| tag.id != id);
                past.insert(id);
            }
            for parent in &block_parents {
                if seen.insert(*parent) {
                    let parent_block = self.stored_block(parent).await?;
                    waiting.insert((parent_block.delta.priority(), *parent));
                }
            }
        }
        Ok(past)
    }
}
