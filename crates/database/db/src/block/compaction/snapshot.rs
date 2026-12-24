use std::collections::BTreeMap;
use std::sync::Arc;

use cid::Cid;
use crdt::field::LwwField;
use crdt::stored::{StoredDocument, StoredField, ValueKind};
use defra_core::BlockCidProfile;
use serde::{Deserialize, Serialize};
use storage::{corekv::Key, keys::blockstore::ToMergeIndexKey};

use crate::{block::heads::document, docid::map, Error, Result, DB};

fn checkpoint_profile(schema: &schema::CollectionVersion) -> BlockCidProfile {
    if schema.proof_history {
        BlockCidProfile::Blake2s256
    } else {
        BlockCidProfile::Sha2_256
    }
}

pub(super) fn verify_checkpoint_block(
    cid: &Cid,
    bytes: &[u8],
    profile: BlockCidProfile,
) -> Result<()> {
    match profile {
        BlockCidProfile::Sha2_256 => blockstore::verify_block_cid(cid, bytes),
        BlockCidProfile::Blake2s256 => blockstore::verify_dag_block_cid(cid, bytes, profile),
    }
    .map_err(|error| Error::Serialization(error.to_string()))
}

/// Materialized LWW state at a single certified document head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwCheckpointSnapshot {
    pub cut: Cid,
    pub document_id: String,
    pub collection_version: String,
    pub deleted: bool,
    pub fields: BTreeMap<String, LwwCheckpointField>,
    pub heads: Vec<LwwCheckpointHead>,
}

pub trait CheckpointBlockFetch<Fetch>: FnMut(Cid, usize) -> Fetch
where
    Fetch: std::future::Future<Output = Result<bytes::Bytes>>,
{
}

impl<F, Fetch> CheckpointBlockFetch<Fetch> for F
where
    F: FnMut(Cid, usize) -> Fetch + ?Sized,
    Fetch: std::future::Future<Output = Result<bytes::Bytes>>,
{
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwCheckpointField {
    pub priority: u64,
    #[serde(with = "serde_bytes")]
    pub value: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub winner: Option<Cid>,
}

impl LwwCheckpointField {
    fn from_stored_state(mut field: StoredField, profile: BlockCidProfile) -> Result<Self> {
        let winner = match (profile, field.kind) {
            (BlockCidProfile::Sha2_256, ValueKind::Lww) => None,
            (BlockCidProfile::Blake2s256, ValueKind::LwwCid) => {
                let digest = LwwField::winner_digest(field.part()).ok_or_else(|| {
                    Error::Serialization("missing proof-profile winner digest".into())
                })?;
                let hash = multihash::Multihash::<64>::wrap(profile.multihash_code(), digest)
                    .map_err(|error| Error::Serialization(error.to_string()))?;
                field.value = field.value.split_off(digest.len());
                Some(Cid::new_v1(defra_core::DAG_CBOR_CODEC, hash))
            }
            _ => {
                return Err(Error::Other(
                    "checkpoint field does not match the collection profile".into(),
                ))
            }
        };
        Ok(Self {
            priority: field.priority,
            value: field.value,
            winner,
        })
    }

    pub(crate) fn to_stored_state(
        &self,
        field: &schema::FieldDescription,
        profile: BlockCidProfile,
    ) -> Result<StoredField> {
        match (profile, self.winner) {
            (BlockCidProfile::Sha2_256, None) => Ok(StoredField {
                name: field.name.clone(),
                kind: ValueKind::Lww,
                priority: self.priority,
                value: self.value.clone(),
            }),
            (BlockCidProfile::Blake2s256, Some(cid))
                if cid.codec() == defra_core::DAG_CBOR_CODEC
                    && cid.hash().code() == profile.multihash_code() =>
            {
                let digest = cid.hash().digest().try_into().map_err(|_| {
                    Error::Serialization("invalid checkpoint winner digest length".into())
                })?;
                LwwField
                    .stored_state_with_digest(field, self.priority, digest, &self.value)
                    .map_err(|error| Error::Serialization(error.to_string()))
            }
            _ => Err(Error::Other(
                "checkpoint field winner does not match the collection profile".into(),
            )),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LwwCheckpointHead {
    pub field: String,
    pub cid: Cid,
    pub priority: u64,
}

/// A field result authenticated by the state proof's public statement.
pub struct ProvenLwwField<'a> {
    pub field: &'a str,
    pub head: Cid,
    pub head_priority: u64,
    pub winner_priority: u64,
    pub winner: Cid,
    pub winner_value: &'a [u8],
}

impl LwwCheckpointSnapshot {
    /// Bind every proven field to the snapshot used for installation.
    ///
    /// The authority separately certifies the composite cut, the document
    /// identity and ancestry commitment. Field proofs do not authenticate them.
    pub fn verify_proven_fields<'a>(
        &self,
        proven: impl IntoIterator<Item = ProvenLwwField<'a>>,
    ) -> Result<()> {
        let mut heads = BTreeMap::new();
        for head in &self.heads {
            if head.field == "C" {
                continue;
            }
            if heads.insert(head.field.as_str(), head).is_some() {
                return Err(Error::Other(
                    "a state proof requires one head per field".into(),
                ));
            }
        }
        if heads.is_empty() || heads.len() != self.fields.len() {
            return Err(Error::Other(
                "checkpoint field and head counts differ".into(),
            ));
        }
        for claim in proven {
            let Some(head) = heads.remove(claim.field) else {
                return Err(Error::Other("unexpected or duplicate proven field".into()));
            };
            let Some(state) = self.fields.get(claim.field) else {
                return Err(Error::Other(
                    "proof names a field missing from the snapshot".into(),
                ));
            };
            if head.cid != claim.head
                || head.priority != claim.head_priority
                || state.winner.is_some_and(|winner| winner != claim.winner)
                || state.priority != claim.winner_priority
                || state.value != claim.winner_value
            {
                return Err(Error::Other(
                    "proven field differs from the checkpoint".into(),
                ));
            }
        }
        if !heads.is_empty() {
            return Err(Error::Other("state proof omits checkpoint fields".into()));
        }
        Ok(())
    }

    /// Encode the state summary to bind into the checkpoint statement.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        ciborium::into_writer(self, &mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        if bytes.len() > defra_core::car::CAR_MAX_CHECKPOINT_BYTES {
            return Err(Error::Other(
                "compaction snapshot exceeds the checkpoint byte limit".into(),
            ));
        }
        Ok(bytes)
    }
}

impl DB {
    /// Export a current LWW document at an exact, single composite head.
    /// Field names are portable across replicas with different local part IDs.
    pub async fn export_lww_checkpoint_snapshot(
        &self,
        collection_name: &str,
        doc_id: &str,
        cut: Cid,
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
        let state = document::load(&txn.headstore()?, doc_ref.doc_short_id).await?;
        let mut heads = Vec::new();
        for (key, priority) in state.live() {
            let (field, cid) = document::parse_name(key)
                .ok_or_else(|| Error::Serialization("malformed checkpoint head".into()))?;
            heads.push(LwwCheckpointHead {
                field: field.to_owned(),
                cid,
                priority,
            });
        }
        let mut composites = heads.iter().filter(|head| head.field == "C");
        if composites.next().is_none_or(|head| head.cid != cut) || composites.next().is_some() {
            return Err(Error::Other(
                "checkpoint cut must be the sole live composite head".into(),
            ));
        }

        let datastore = txn.datastore()?;
        let version = datastore
            .get(&collection.version_key(doc_ref.doc_short_id))
            .await?;
        if version.as_deref() != Some(collection.version_id().as_bytes()) {
            return Err(Error::Other(
                "checkpoint requires the current collection version".into(),
            ));
        }
        let document_key = collection.doc_key(doc_ref.doc_short_id);
        let size = datastore
            .get_size(&document_key)
            .await?
            .ok_or_else(|| Error::Other("checkpoint document state is missing".into()))?;
        if size > defra_core::car::CAR_MAX_CHECKPOINT_BYTES {
            return Err(Error::Other(
                "compaction snapshot exceeds the checkpoint byte limit".into(),
            ));
        }
        let raw = datastore
            .get(&document_key)
            .await?
            .ok_or_else(|| Error::Other("checkpoint document state is missing".into()))?;
        let stored = StoredDocument::decode(&raw).ok_or_else(|| {
            Error::Serialization("checkpoint requires field-encoded document state".into())
        })?;
        let mut fields = BTreeMap::new();
        let profile = checkpoint_profile(collection.schema());
        for field in stored.fields.into_values() {
            let name = field.name.clone();
            let state = LwwCheckpointField::from_stored_state(field, profile)?;
            if fields.insert(name, state).is_some() {
                return Err(Error::Serialization("duplicate checkpoint field".into()));
            }
        }
        heads.sort_unstable_by(|left, right| {
            (&left.field, left.cid).cmp(&(&right.field, right.cid))
        });
        Ok(LwwCheckpointSnapshot {
            cut,
            document_id,
            collection_version: collection.version_id().to_owned(),
            deleted: collection
                .is_deleted(&datastore, doc_ref.doc_short_id)
                .await?,
            fields,
            heads,
        })
    }
}

/// Authorization prepared for a particular document and collection version.
pub struct LwwRestoreAccess {
    store: Arc<storage::DynStore>,
    missing: Cid,
    cut: Cid,
    collection_name: String,
    version: String,
    policy: Option<schema::PolicyDescription>,
    doc_id: String,
    reader: Option<(Arc<dyn acp::DocumentACP>, identity::Did)>,
}

async fn require_local_reader(
    txn: &crate::txn::DbTxn,
    provider: &dyn acp::DocumentACP,
    did: &identity::Did,
    policy: &schema::PolicyDescription,
    doc_id: &str,
) -> Result<()> {
    let scoped = provider.bind_transaction(txn.acpstore()?).ok_or_else(|| {
        Error::Other("document ACP cannot join the checkpoint transaction".into())
    })?;
    require_registered_reader(
        scoped.as_ref(),
        &acp::Identity::Authenticated(did.clone()),
        policy,
        doc_id,
    )
    .await
}

async fn require_registered_reader(
    provider: &dyn acp::DocumentACP,
    identity: &acp::Identity,
    policy: &schema::PolicyDescription,
    doc_id: &str,
) -> Result<()> {
    use acp::{DocumentPermission, DocumentRegistration};

    if provider
        .document_registration(&policy.id, &policy.resource_name, doc_id)
        .await
        .map_err(Error::DocumentAcp)?
        != DocumentRegistration::Live
    {
        return Err(Error::Other(
            "checkpoint document has no live ACP registration".into(),
        ));
    }
    let reads = |actor| {
        provider.check_doc_access(
            actor,
            DocumentPermission::Read,
            &policy.id,
            &policy.resource_name,
            doc_id,
        )
    };
    if reads(identity).await.map_err(Error::DocumentAcp)? {
        return Ok(());
    }
    if let Some(actor) = provider.own_actor().map(acp::Identity::Authenticated) {
        if actor != *identity && reads(&actor).await.map_err(Error::DocumentAcp)? {
            return Ok(());
        }
    }
    Err(Error::Other(
        "checkpoint document is not readable by this replica".into(),
    ))
}

impl<V> super::CheckpointStore<'_, V>
where
    V: super::CheckpointVerifier,
{
    /// Resolve a document's identity when the fetch is scoped to a collection.
    pub async fn staged_lww_document(
        &self,
        missing: &Cid,
        cut: &Cid,
        collection_version: &str,
    ) -> Result<Option<String>> {
        let Some(notice) = self.staged_checkpoint(missing, cut).await? else {
            return Ok(None);
        };
        let snapshot = LwwCheckpointSnapshot::decode(&notice.checkpoint)?;
        if snapshot.collection_version != collection_version || snapshot.document_id.is_empty() {
            return Ok(None);
        }
        Ok(Some(snapshot.document_id))
    }

    /// Get the exact blocks to fetch for a staged LWW restore.
    ///
    /// The caller supplies the document and collection version from the sync
    /// request. Check access before the transport can persist any requested
    /// blocks. Installation independently checks for revocation during fetch.
    pub async fn staged_lww_restore_heads(
        &self,
        missing: &Cid,
        cut: &Cid,
        doc_id: &str,
        collection_version: &str,
        limit: usize,
    ) -> Result<Option<Vec<Cid>>> {
        let Some(notice) = self.staged_checkpoint(missing, cut).await? else {
            return Ok(None);
        };
        let snapshot = LwwCheckpointSnapshot::from_checkpoint(&notice.checkpoint, doc_id)?;
        if snapshot.collection_version != collection_version {
            return Err(Error::Other(
                "checkpoint snapshot differs from the requested collection version".into(),
            ));
        }
        let mut heads = std::collections::BTreeSet::new();
        for head in snapshot.heads {
            heads.insert(head.cid);
            if heads.len() > limit {
                return Err(Error::Other("checkpoint restore heads exceed limit".into()));
            }
        }
        if !heads.contains(cut) {
            return Err(Error::Other("checkpoint restore heads omit the cut".into()));
        }
        let collection = self
            .db
            .get_collection_by_version_id_full(collection_version)
            .await?
            .ok_or_else(|| Error::CollectionNotFound(collection_version.to_owned()))?;
        let access = self
            .prepare_lww_restore_access(collection.name(), doc_id, missing, cut)
            .await?;
        if access.version != collection_version {
            return Err(Error::Other(
                "checkpoint collection policy changed during restore".into(),
            ));
        }
        if let (Some((provider, did)), Some(policy)) = (&access.reader, &access.policy) {
            if provider.supports_transactions() {
                let txn = self.db.new_txn(true).await?;
                require_local_reader(&txn, provider.as_ref(), did, policy, doc_id).await?;
            }
        }
        Ok(Some(heads.into_iter().collect()))
    }

    /// Fetch and install the verified heads of a staged LWW checkpoint.
    ///
    /// The fetcher must enforce the sync request's read authorization and
    /// response size limit. Fetched blocks are checked against their CIDs
    /// before the authorized restore commits them with the document.
    pub async fn recover_staged_lww<F, Fetch>(
        &self,
        collection_name: &str,
        doc_id: &str,
        missing: &Cid,
        cut: &Cid,
        limits: super::SliceLimits,
        mut fetch: F,
    ) -> Result<()>
    where
        F: CheckpointBlockFetch<Fetch>,
        Fetch: std::future::Future<Output = Result<bytes::Bytes>>,
    {
        let collection = self
            .db
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        let heads = self
            .staged_lww_restore_heads(missing, cut, doc_id, collection.version_id(), limits.blocks)
            .await?
            .ok_or_else(|| Error::Other("checkpoint notice has not been staged".into()))?;
        let to_fetch = {
            let txn = self.db.new_txn(true).await?;
            let blocks = txn.blockstore()?;
            let mut missing = Vec::new();
            for cid in heads {
                if !blocks.has(&cid.to_bytes()).await? {
                    missing.push(cid);
                }
            }
            missing
        };
        let mut remaining = limits.bytes;
        let mut fetched = Vec::with_capacity(to_fetch.len());
        for cid in to_fetch {
            let block = fetch(cid, remaining).await?;
            remaining = remaining.checked_sub(block.len()).ok_or_else(|| {
                Error::Other("checkpoint recovery exceeds the fetch byte limit".into())
            })?;
            verify_checkpoint_block(&cid, &block, checkpoint_profile(collection.schema()))?;
            fetched.push((cid, block));
        }
        let access = self
            .prepare_lww_restore_access(collection_name, doc_id, missing, cut)
            .await?;
        self.restore_with_heads(access, fetched).await
    }

    /// Restore an LWW checkpoint into a new local document history. All heads
    /// named by the snapshot must already have been fetched.
    pub async fn restore_lww_checkpoint(
        &self,
        collection_name: &str,
        doc_id: &str,
        missing: &Cid,
        cut: &Cid,
    ) -> Result<()> {
        let access = self
            .prepare_lww_restore_access(collection_name, doc_id, missing, cut)
            .await?;
        self.restore_prepared_lww_checkpoint(access).await
    }

    /// Consult remote authorization before entering the database write worker.
    /// A local provider is checked in the transaction that installs the document.
    pub async fn prepare_lww_restore_access(
        &self,
        collection_name: &str,
        doc_id: &str,
        missing: &Cid,
        cut: &Cid,
    ) -> Result<LwwRestoreAccess> {
        let collection = self
            .db
            .get_collection(collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(collection_name.to_owned()))?;
        if collection.schema().governance_root.is_some() {
            return Err(Error::Other(
                "checkpoint cannot establish collection governance admission".into(),
            ));
        }
        let policy = self.db.effective_policy_for_version(collection.schema())?;
        if policy.is_none() && collection.schema().policy_cid.is_some() {
            return Err(Error::Other(
                "checkpoint collection policy is unavailable".into(),
            ));
        }
        let mut reader = None;
        if let Some(policy) = &policy {
            let provider = self.db.document_acp().ok_or_else(|| {
                Error::Other("checkpoint collection requires a document ACP provider".into())
            })?;
            let did = self.db.node_did().ok_or_else(|| {
                Error::Other("protected checkpoint recovery requires a node identity".into())
            })?;
            if !provider.supports_transactions() {
                require_registered_reader(
                    provider.as_ref(),
                    &acp::Identity::Authenticated(did.clone()),
                    policy,
                    doc_id,
                )
                .await?;
            }
            reader = Some((provider.clone(), did));
        }
        Ok(LwwRestoreAccess {
            store: self.db.store().clone(),
            missing: *missing,
            cut: *cut,
            collection_name: collection_name.to_owned(),
            version: collection.version_id().to_owned(),
            policy,
            doc_id: doc_id.to_owned(),
            reader,
        })
    }

    /// Install only into the collection version authorized for the document.
    pub async fn restore_prepared_lww_checkpoint(&self, access: LwwRestoreAccess) -> Result<()> {
        self.restore_with_heads(access, Vec::new()).await
    }

    async fn restore_with_heads(
        &self,
        access: LwwRestoreAccess,
        fetched: Vec<(Cid, bytes::Bytes)>,
    ) -> Result<()> {
        if !Arc::ptr_eq(self.db.store(), &access.store)
            || access.reader.as_ref().is_some_and(|(provider, did)| {
                self.db
                    .document_acp()
                    .is_none_or(|current| !Arc::ptr_eq(current, provider))
                    || self.db.node_did().as_ref() != Some(did)
            })
        {
            return Err(Error::Other(
                "checkpoint access belongs to another database".into(),
            ));
        }
        let collection = self
            .db
            .get_collection(&access.collection_name)?
            .ok_or_else(|| Error::CollectionNotFound(access.collection_name.clone()))?;
        if collection.version_id() != access.version
            || self.db.effective_policy_for_version(collection.schema())? != access.policy
        {
            return Err(Error::Other(
                "checkpoint collection policy changed during restore".into(),
            ));
        }
        let doc_ref = {
            let txn = self.db.new_txn(true).await?;
            map::get_doc_ref(&txn.systemstore()?, &access.doc_id).await?
        };
        let doc_short_id = match doc_ref {
            Some(doc_ref) if doc_ref.collection_short_id == collection.resolved_root_id() => {
                doc_ref.doc_short_id
            }
            Some(_) => {
                return Err(Error::Other(
                    "checkpoint document is outside the collection".into(),
                ))
            }
            None => self.db.next_doc_short_id().await?,
        };
        let profile = checkpoint_profile(collection.schema());
        let (missing, cut) = (access.missing, access.cut);
        let collection_name = access.collection_name.clone();
        let doc_id = access.doc_id.clone();
        let install_doc_id = doc_id.clone();
        let version = access.version.clone();
        let policy = access.policy.clone();
        let reader = access.reader.clone();
        let bus = self.db.event_bus().cloned();
        self.restore_staged_checkpoint_with_profile(
            super::checkpoint::StagedRestoreRequest {
                missing: &missing,
                cut: &cut,
                doc_short_id,
                profile,
                allow_advance: true,
            },
            move |txn, checkpoint, previous| {
                Box::pin(async move {
                    let snapshot =
                        LwwCheckpointSnapshot::from_checkpoint(checkpoint, &install_doc_id)?;
                    if snapshot.collection_version != version {
                        return Err(Error::Other(
                            "checkpoint collection version changed during restore".into(),
                        ));
                    }
                    let previous = previous
                        .map(|previous| {
                            LwwCheckpointSnapshot::from_checkpoint(previous, &install_doc_id)
                        })
                        .transpose()?;
                    snapshot
                        .install(
                            txn,
                            &collection_name,
                            doc_short_id,
                            previous.as_ref(),
                            bus.as_ref(),
                        )
                        .await
                })
            },
            move |txn, _| {
                Box::pin(async move {
                    if let (Some((provider, identity)), Some(policy)) = (&reader, &policy) {
                        if provider.supports_transactions() {
                            require_local_reader(txn, provider.as_ref(), identity, policy, &doc_id)
                                .await?;
                        }
                    }
                    if !fetched.is_empty() {
                        let blocks = txn.blockstore()?;
                        for (cid, block) in fetched {
                            blocks.set(&cid.to_bytes(), &block).await?;
                        }
                    }
                    Ok(())
                })
            },
        )
        .await
    }
}

impl LwwCheckpointSnapshot {
    pub(super) fn from_checkpoint(checkpoint: &super::Checkpoint, doc_id: &str) -> Result<Self> {
        let snapshot = Self::decode(checkpoint)?;
        if snapshot.document_id != doc_id {
            return Err(Error::Other(
                "checkpoint snapshot differs from the requested document".into(),
            ));
        }
        Ok(snapshot)
    }

    fn decode(checkpoint: &super::Checkpoint) -> Result<Self> {
        let mut bytes = checkpoint.state_summary.as_slice();
        let snapshot: Self = ciborium::from_reader(&mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        if !bytes.is_empty() || snapshot.cut != checkpoint.cut {
            return Err(Error::Other("invalid checkpoint state summary".into()));
        }
        Ok(snapshot)
    }

    async fn install(
        &self,
        txn: &crate::txn::DbTxn,
        collection_name: &str,
        short_id: u64,
        previous: Option<&Self>,
        bus: Option<&Arc<dyn events::Bus>>,
    ) -> Result<()> {
        use crate::collection::loader::get_collection_with_index_manager_query;

        let (collection, datastore, system, indexes) =
            get_collection_with_index_manager_query(txn, collection_name)
                .await
                .map_err(|error| Error::Other(error.to_string()))?;
        let root_id = collection.resolved_root_id();
        if self.collection_version != collection.version_id()
            || collection.schema().fields.iter().any(|field| {
                !matches!(
                    field.crdt_type,
                    schema::CType::None | schema::CType::LwwRegister
                )
            })
        {
            return Err(Error::Other(
                "unsupported collection version for LWW checkpoint".into(),
            ));
        }
        let doc_key = collection.doc_key(short_id);
        if (previous.is_none() && datastore.has(&doc_key).await?)
            || collection.is_deleted(&datastore, short_id).await?
            || map::get_doc_id(&system, short_id)
                .await?
                .is_some_and(|id| id != self.document_id)
            || map::get_doc_ref(&system, &self.document_id)
                .await?
                .is_some_and(|doc_ref| {
                    doc_ref.doc_short_id != short_id || doc_ref.collection_short_id != root_id
                })
        {
            return Err(Error::Other(
                "checkpoint restoration would replace an existing document".into(),
            ));
        }

        let parts = collection
            .part_ids(&datastore)
            .await?
            .ok_or_else(|| Error::Other("checkpoint requires local field IDs".into()))?;
        let profile = checkpoint_profile(collection.schema());
        let mut stored = StoredDocument::default();
        for (name, value) in &self.fields {
            let field = collection
                .schema()
                .field_by_name(name)
                .ok_or_else(|| Error::Other("checkpoint contains an unknown field".into()))?;
            let id = parts
                .get(name)
                .ok_or_else(|| Error::Other("checkpoint field has no local ID".into()))?;
            stored
                .fields
                .insert(*id, value.to_stored_state(field, profile)?);
        }
        let mut materialized = stored
            .materialize(collection.schema_arc(), collection.crdts())
            .ok_or_else(|| Error::InvalidDocument("invalid checkpoint field state".into()))?;
        let document_id = ::document::DocID::from_string(&self.document_id)
            .map_err(|error| Error::InvalidDocument(error.to_string()))?;
        materialized.set_id(document_id);
        materialized.set_deleted(self.deleted);
        collection.validate_document(&materialized)?;
        let blockstore = txn.blockstore()?;
        let headstore = txn.headstore()?;
        let mut write = storage::merge::head_set::Write::default();
        let (state, previous_doc) = if let Some(previous) = previous {
            let state =
                super::checkpoint::read_validated_heads(&headstore, &document::set_key(short_id))
                    .await?;
            let expected: BTreeMap<_, _> = previous
                .heads
                .iter()
                .map(|head| (document::name(&head.field, &head.cid), head.priority))
                .collect();
            if previous.deleted
                || previous.collection_version != self.collection_version
                || collection
                    .load_version(&datastore, short_id)
                    .await?
                    .as_deref()
                    != Some(self.collection_version.as_str())
                || state.ahead().next().is_some()
                || !state.live().eq(expected
                    .iter()
                    .map(|(name, priority)| (name.as_slice(), *priority)))
            {
                return Err(Error::Other(
                    "checkpoint advancement would overwrite live history".into(),
                ));
            }
            let raw = datastore
                .get(&doc_key)
                .await?
                .ok_or_else(|| Error::Other("checkpoint document state is missing".into()))?;
            let old = StoredDocument::decode(&raw)
                .ok_or_else(|| Error::Serialization("invalid prior checkpoint state".into()))?;
            let old_fields = old
                .fields
                .values()
                .map(|field| {
                    LwwCheckpointField::from_stored_state(field.clone(), profile)
                        .map(|value| (field.name.clone(), value))
                })
                .collect::<Result<BTreeMap<_, _>>>()?;
            if old_fields != previous.fields {
                return Err(Error::Other(
                    "checkpoint advancement would overwrite live state".into(),
                ));
            }
            let mut old_doc = old
                .materialize(collection.schema_arc(), collection.crdts())
                .ok_or_else(|| {
                    Error::InvalidDocument("invalid prior checkpoint document".into())
                })?;
            old_doc.set_id(
                ::document::DocID::from_string(&self.document_id)
                    .map_err(|error| Error::InvalidDocument(error.to_string()))?,
            );
            let retained: BTreeMap<_, _> = self
                .heads
                .iter()
                .map(|head| (document::name(&head.field, &head.cid), head.priority))
                .collect();
            for name in expected.keys() {
                if !retained.contains_key(name) {
                    write.supersede(name);
                }
            }
            (state, Some(old_doc))
        } else {
            (document::load(&headstore, short_id).await?, None)
        };
        collection.validate_relation_ids(&materialized, previous_doc.as_ref())?;
        let mut composites = 0;
        for head in &self.heads {
            if head.field == "C" {
                composites += 1;
                if head.cid != self.cut {
                    return Err(Error::Other(
                        "checkpoint includes a different composite head".into(),
                    ));
                }
            } else if collection.schema().field_by_name(&head.field).is_none() {
                return Err(Error::Other(
                    "checkpoint includes an unknown field head".into(),
                ));
            }
            let raw = blockstore.get(&head.cid.to_bytes()).await?.ok_or_else(|| {
                Error::Other(format!("checkpoint head {} must be fetched", head.cid))
            })?;
            verify_checkpoint_block(&head.cid, &raw, profile)?;
            let block = defra_core::Block::from_dag_cbor(&raw)
                .map_err(|error| Error::Serialization(error.to_string()))?;
            if block.encryption.is_some()
                || block.delta.priority() != head.priority
                || (profile == BlockCidProfile::Blake2s256 && block.signature.is_some())
            {
                return Err(Error::Other("checkpoint head metadata is invalid".into()));
            }
            if profile == BlockCidProfile::Blake2s256 {
                let expected = match &block.delta {
                    defra_core::CrdtDelta::Composite(delta) => {
                        head.field == "C"
                            && delta.collection_version_id == self.collection_version
                            && (delta.status == 2) == self.deleted
                    }
                    defra_core::CrdtDelta::Lww(delta) => {
                        head.field == delta.field_name
                            && delta.collection_version_id == self.collection_version
                    }
                    _ => false,
                };
                if !expected {
                    return Err(Error::Other(
                        "proof checkpoint head differs from its snapshot".into(),
                    ));
                }
            }
            blockstore
                .delete(&ToMergeIndexKey::new(head.cid).bytes())
                .await?;
            map::set_block_doc_id_mapping(&system, &head.cid.to_string(), &self.document_id)
                .await?;
            let key =
                storage::keys::headstore::HeadstoreDocKey::new(short_id, &head.field, head.cid);
            if !document::publish(&headstore, &state, &mut write, &key, head.priority, &[]).await? {
                // A single immutable block can head more than one field.
                write.add(&document::name(&head.field, &head.cid), head.priority);
            }
        }
        if composites != 1 {
            return Err(Error::Other(
                "checkpoint needs exactly one composite head".into(),
            ));
        }

        map::set_doc_id_mapping(&system, root_id, short_id, &self.document_id).await?;
        let note = crate::sync_query::NoteTo {
            collection_root_id: root_id,
            requests: txn.owed_requests(),
        };
        document::commit(&headstore, short_id, &write, Some(note)).await?;
        crate::read::related_history::record(&headstore, short_id, &self.cut).await?;
        let encoded = stored
            .encode()
            .ok_or_else(|| Error::Serialization("invalid LWW checkpoint state".into()))?;
        datastore.set(&doc_key, &encoded).await?;
        collection.store_version(&datastore, short_id).await?;
        let conflicts = if let Some(old_doc) = &previous_doc {
            collection.release_series(&datastore, old_doc).await?;
            if self.deleted {
                indexes
                    .on_document_delete(&datastore, old_doc, short_id, collection.schema())
                    .await?;
                Vec::new()
            } else {
                crate::event::updates::record(
                    &system,
                    root_id,
                    &self.document_id,
                    short_id,
                    &self.cut.to_string(),
                )
                .await?;
                indexes
                    .on_document_update_merge(
                        &datastore,
                        &system,
                        old_doc,
                        &materialized,
                        short_id,
                        collection.schema(),
                    )
                    .await?
            }
        } else if !self.deleted {
            let conflicts = indexes
                .on_document_create_merge(
                    &datastore,
                    &system,
                    &materialized,
                    short_id,
                    collection.schema(),
                )
                .await?;
            crate::event::arrivals::record(&system, root_id, &self.document_id).await?;
            conflicts
        } else {
            Vec::new()
        };
        crate::event::emission::register_ordered_events(
            txn,
            bus,
            conflicts
                .into_iter()
                .map(events::Message::unique_index_conflict)
                .collect(),
        )?;
        if self.deleted {
            collection.set_deletion_marker(&datastore, short_id).await?;
        } else {
            collection.claim_series(&datastore, &materialized).await?;
        }
        crate::document_projection::project_document(
            &datastore,
            collection.name(),
            &self.document_id,
        )
        .await?;
        Ok(())
    }
}

pub(crate) async fn active_lww_snapshot(
    txn: &crate::txn::DbTxn,
    doc_id: &str,
    collection: &schema::CollectionVersion,
) -> Result<Option<LwwCheckpointSnapshot>> {
    let Some(doc_ref) = map::get_doc_ref(&txn.systemstore()?, doc_id).await? else {
        return Ok(None);
    };
    let Some(checkpoint) = super::checkpoint::active_checkpoint(txn, doc_ref.doc_short_id).await?
    else {
        return Ok(None);
    };
    let Ok(snapshot) = LwwCheckpointSnapshot::from_checkpoint(&checkpoint, doc_id) else {
        return Ok(None);
    };
    Ok((snapshot.collection_version == collection.version_id).then_some(snapshot))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proof_checkpoint_preserves_winner_in_stored_field() {
        let field = schema::FieldDescription::new(
            "1",
            "title",
            schema::FieldKind::string(),
            schema::CType::LwwRegister,
        );
        let profile = BlockCidProfile::Blake2s256;
        let checkpoint = LwwCheckpointField {
            priority: 2,
            value: b"aa".to_vec(),
            winner: Some(profile.cid(b"winning block").unwrap()),
        };
        let stored = checkpoint.to_stored_state(&field, profile).unwrap();
        assert_eq!(
            LwwCheckpointField::from_stored_state(stored, profile).unwrap(),
            checkpoint
        );
        assert!(checkpoint
            .to_stored_state(&field, BlockCidProfile::Sha2_256)
            .is_err());
        assert!(LwwCheckpointField {
            winner: None,
            ..checkpoint
        }
        .to_stored_state(&field, profile)
        .is_err());
    }

    #[test]
    fn proof_checkpoint_relation_keeps_canonical_bytes_that_resemble_a_wire_envelope() {
        let field = schema::FieldDescription::new(
            "1",
            "rel",
            schema::FieldKind::relation("bafytarget", false),
            schema::CType::LwwRegister,
        );
        let json = serde_json::json!({
            "values": {"a": {"crdt_type": 1, "value": "x"}}
        });
        let value = ::document::NormalValue::Json(json.clone());
        let item = ::document::encoding::register_json_to_cbor(&json).unwrap();
        let mut canonical = Vec::new();
        ciborium::into_writer(&item, &mut canonical).unwrap();
        let profile = BlockCidProfile::Blake2s256;
        let checkpoint = LwwCheckpointField {
            priority: 2,
            value: canonical.clone(),
            winner: Some(profile.cid(&canonical).unwrap()),
        };
        let stored = checkpoint.to_stored_state(&field, profile).unwrap();
        assert_eq!(&stored.value[32..], canonical.as_slice());
        assert_eq!(stored.materialize(&crdt::Crdts::default()), Some(value));
        assert_eq!(
            LwwCheckpointField::from_stored_state(stored, profile).unwrap(),
            checkpoint
        );
    }
}
