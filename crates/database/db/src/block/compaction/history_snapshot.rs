use std::collections::{BTreeMap, BTreeSet};

use cid::Cid;
use crdt::stored::{StoredField, ValueKind};
use defra_core::{Block, BlockCidProfile, CrdtDelta, LwwDeltaPayload};
use storage::corekv::Store;

use super::{
    checkpoint::active_checkpoint, inspect_slice_with_optional_boundaries, LwwCheckpointField,
    LwwCheckpointHead, LwwCheckpointSnapshot, SliceLimits,
};
use crate::{collection::Collection, docid::map, Error, Result, DB};

impl<S> DB<S>
where
    S: Store,
{
    /// Reconstruct LWW state at a retained historical composite cut.
    pub async fn export_historical_lww_checkpoint(
        &self,
        collection_name: &str,
        doc_id: &str,
        cut: Cid,
        limits: SliceLimits,
    ) -> Result<LwwCheckpointSnapshot> {
        self.export_historical_lww_checkpoint_with_profile(
            collection_name,
            doc_id,
            cut,
            limits,
            BlockCidProfile::Sha2_256,
        )
        .await
    }

    /// Replay history with the requested DAG CID and LWW ordering profile.
    pub async fn export_historical_lww_checkpoint_with_profile(
        &self,
        collection_name: &str,
        doc_id: &str,
        cut: Cid,
        limits: SliceLimits,
        profile: BlockCidProfile,
    ) -> Result<LwwCheckpointSnapshot> {
        let collection = self
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        if collection.schema().fields.iter().any(|field| {
            !matches!(
                field.crdt_type,
                schema::CType::None | schema::CType::LwwRegister
            )
        }) {
            return Err(Error::Other(
                "checkpoint snapshot requires LWW fields".into(),
            ));
        }

        let txn = self.new_txn(true).await?;
        let system = txn.systemstore()?;
        let doc_ref = map::get_doc_ref(&system, doc_id)
            .await?
            .filter(|doc_ref| doc_ref.collection_short_id == collection.resolved_root_id())
            .ok_or_else(|| Error::Other("checkpoint document is outside the collection".into()))?;
        let document_id = map::get_doc_id(&system, doc_ref.doc_short_id)
            .await?
            .ok_or_else(|| Error::Other("checkpoint document lacks a canonical ID".into()))?;
        if !map::owns_block(&system, &cut.to_string(), &document_id).await? {
            return Err(Error::Other(
                "checkpoint cut belongs to another document".into(),
            ));
        }

        let mut replay = FieldReplay {
            profile,
            ..Default::default()
        };
        let mut previous = Vec::new();
        let mut field_boundaries = Vec::new();
        if let Some(checkpoint) = active_checkpoint(&txn, doc_ref.doc_short_id).await? {
            let snapshot = LwwCheckpointSnapshot::from_checkpoint(&checkpoint, &document_id)?;
            if snapshot.collection_version != collection.version_id() {
                return Err(Error::Other(
                    "checkpoint history crosses a schema version".into(),
                ));
            }
            if snapshot
                .heads
                .iter()
                .any(|head| head.cid.hash().code() != profile.multihash_code())
                || (profile == BlockCidProfile::Blake2s256
                    && snapshot.fields.values().any(|field| field.winner.is_none()))
            {
                return Err(Error::Other("checkpoint has another CID profile".into()));
            }
            if cut == checkpoint.cut {
                return Ok(snapshot);
            }
            previous.push(checkpoint.cut);
            for head in snapshot.heads.into_iter().filter(|head| head.field != "C") {
                field_boundaries.push(head.cid);
                replay.heads.insert((head.field, head.cid), head.priority);
            }
            for (name, state) in snapshot.fields {
                replay.states.insert(
                    name.clone(),
                    (
                        StoredField {
                            name,
                            kind: ValueKind::Lww,
                            priority: state.priority,
                            value: state.value,
                        },
                        state.winner,
                    ),
                );
            }
        }
        let slice = inspect_slice_with_optional_boundaries(
            &txn.blockstore()?,
            cut,
            &previous,
            &field_boundaries,
            limits,
            profile,
        )
        .await?;
        let mut composite = None;
        for (cid, raw) in slice.blocks {
            let block = Block::from_dag_cbor(&raw)
                .map_err(|error| Error::Serialization(error.to_string()))?;
            if profile == BlockCidProfile::Blake2s256 && block.signature.is_some() {
                return Err(Error::Other(
                    "proof profile requires unsigned blocks".into(),
                ));
            }
            match block.delta {
                CrdtDelta::Composite(payload)
                    if payload.collection_version_id == collection.version_id() =>
                {
                    if cid == cut {
                        composite = Some((payload.priority, payload.status == 2));
                    }
                }
                CrdtDelta::Lww(delta) if delta.collection_version_id == collection.version_id() => {
                    replay.field(&collection, cid, &delta, block.heads.unwrap_or_default())?;
                }
                CrdtDelta::Immutable(payload)
                    if profile == BlockCidProfile::Sha2_256
                        && payload.collection_version_id == collection.version_id() =>
                {
                    let parents = block.heads.unwrap_or_default();
                    for delta in payload.lww_deltas() {
                        replay.field(&collection, cid, &delta, parents.iter().copied())?;
                    }
                }
                _ => {
                    return Err(Error::Other(
                        "checkpoint history has an unsupported delta or schema version".into(),
                    ))
                }
            }
        }

        let (priority, deleted) = composite.ok_or_else(|| {
            Error::Other("checkpoint history omits the requested composite cut".into())
        })?;
        let fields = replay
            .states
            .into_iter()
            .map(|(field, (state, winner))| {
                (
                    field,
                    LwwCheckpointField {
                        priority: state.priority,
                        value: state.value,
                        winner,
                    },
                )
            })
            .collect();
        let mut heads: Vec<_> = std::iter::once(LwwCheckpointHead {
            field: "C".into(),
            cid: cut,
            priority,
        })
        .chain(
            replay
                .heads
                .into_iter()
                .filter_map(|((field, cid), priority)| {
                    (!replay.superseded.contains(&(field.clone(), cid))).then_some(
                        LwwCheckpointHead {
                            field,
                            cid,
                            priority,
                        },
                    )
                }),
        )
        .collect();

        heads.sort_unstable_by(|left, right| {
            (&left.field, left.cid).cmp(&(&right.field, right.cid))
        });

        Ok(LwwCheckpointSnapshot {
            cut,
            document_id,
            collection_version: collection.version_id().to_owned(),
            deleted,
            fields,
            heads,
        })
    }
}

#[derive(Default)]
struct FieldReplay {
    profile: BlockCidProfile,
    states: BTreeMap<String, (StoredField, Option<Cid>)>,
    heads: BTreeMap<(String, Cid), u64>,
    superseded: BTreeSet<(String, Cid)>,
}

impl FieldReplay {
    fn field(
        &mut self,
        collection: &Collection,
        cid: Cid,
        delta: &LwwDeltaPayload,
        parents: impl IntoIterator<Item = Cid>,
    ) -> Result<()> {
        let name = &delta.field_name;
        let field = collection
            .schema()
            .field_by_name(name)
            .ok_or_else(|| Error::Other("checkpoint history names an unknown field".into()))?;
        let crdt = collection
            .crdts()
            .field(schema::CType::LwwRegister)
            .ok_or_else(|| Error::Other("missing LWW register".into()))?;
        let incoming = crdt
            .block_state(field, delta.priority, &delta.data)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        match self.states.get_mut(name) {
            Some((current, winner)) if self.profile == BlockCidProfile::Blake2s256 => {
                let previous =
                    winner.ok_or_else(|| Error::Other("missing proof winner CID".into()))?;
                if (incoming.priority, cid.to_bytes()) > (current.priority, previous.to_bytes()) {
                    *current = incoming;
                    *winner = Some(cid);
                }
            }
            Some((current, _)) => {
                crdt.merge(current, incoming)
                    .ok_or_else(|| Error::Serialization("invalid LWW checkpoint state".into()))?;
            }
            None => {
                let winner = (self.profile == BlockCidProfile::Blake2s256).then_some(cid);
                self.states.insert(name.clone(), (incoming, winner));
            }
        }
        self.heads.insert((name.clone(), cid), delta.priority);
        self.superseded
            .extend(parents.into_iter().map(|parent| (name.clone(), parent)));
        Ok(())
    }
}
