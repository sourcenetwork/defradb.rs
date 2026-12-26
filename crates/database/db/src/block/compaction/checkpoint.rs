use cid::Cid;
use rapidhash::{HashSetExt, RapidHashSet};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{Error, Result, DB};

use super::{inspect_slice, CompactionSlice, SliceLimits};

/// Evidence for a proposed document checkpoint. A verifier defines the
/// accepted formats and checks them against its configured trust roots.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckpointEvidence {
    AuthoritySigned(#[serde(with = "serde_bytes")] Vec<u8>),
    StateProof(#[serde(with = "serde_bytes")] Vec<u8>),
    Hybrid {
        #[serde(with = "serde_bytes")]
        authority: Vec<u8>,
        #[serde(with = "serde_bytes")]
        state_proof: Vec<u8>,
    },
}

/// The statement that checkpoint evidence must authenticate.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Checkpoint {
    pub cut: Cid,
    pub previous: Vec<Cid>,
    pub history_root: [u8; 32],
    #[serde(with = "serde_bytes")]
    pub state_summary: Vec<u8>,
    pub evidence: CheckpointEvidence,
}

pub trait RestoreCheckpointInstall:
    for<'txn> FnOnce(
    &'txn crate::txn::DbTxn,
    &'txn Checkpoint,
) -> futures::future::LocalBoxFuture<'txn, Result<()>>
{
}

impl<Install> RestoreCheckpointInstall for Install where
    Install: for<'txn> FnOnce(
            &'txn crate::txn::DbTxn,
            &'txn Checkpoint,
        ) -> futures::future::LocalBoxFuture<'txn, Result<()>>
        + ?Sized
{
}

pub(super) trait RestoreCheckpointProfileInstall:
    for<'txn> FnOnce(
    &'txn crate::txn::DbTxn,
    &'txn Checkpoint,
    Option<&'txn Checkpoint>,
) -> futures::future::LocalBoxFuture<'txn, Result<()>>
{
}

impl<Install> RestoreCheckpointProfileInstall for Install where
    Install: for<'txn> FnOnce(
            &'txn crate::txn::DbTxn,
            &'txn Checkpoint,
            Option<&'txn Checkpoint>,
        ) -> futures::future::LocalBoxFuture<'txn, Result<()>>
        + ?Sized
{
}

pub(super) trait RestoreCheckpointProfileValidate:
    for<'txn> FnOnce(
    &'txn crate::txn::DbTxn,
    &'txn Checkpoint,
) -> futures::future::LocalBoxFuture<'txn, Result<()>>
{
}

impl<Validate> RestoreCheckpointProfileValidate for Validate where
    Validate: for<'txn> FnOnce(
            &'txn crate::txn::DbTxn,
            &'txn Checkpoint,
        ) -> futures::future::LocalBoxFuture<'txn, Result<()>>
        + ?Sized
{
}

pub(super) struct StagedRestoreRequest<'a> {
    pub(super) missing: &'a Cid,
    pub(super) cut: &'a Cid,
    pub(super) doc_short_id: u64,
    pub(super) profile: defra_core::BlockCidProfile,
    pub(super) allow_advance: bool,
}

/// Digest of a checkpoint statement for an external authority to finalize.
///
/// The deployment domain binds evidence to the intended database or cluster.
/// Prior boundaries are a set. An authority and verifier can therefore use
/// the same digest regardless of their iteration order.
pub fn checkpoint_digest(
    domain: &[u8],
    cut: &Cid,
    previous: &[Cid],
    history_root: &[u8; 32],
    state_summary: &[u8],
) -> [u8; 32] {
    fn hash_bytes(hash: &mut Sha256, value: &[u8]) {
        hash.update((value.len() as u64).to_be_bytes());
        hash.update(value);
    }

    let mut previous: Vec<_> = previous.iter().map(Cid::to_bytes).collect();
    previous.sort_unstable();

    let mut hash = Sha256::new();
    hash.update(b"defradb/compaction/checkpoint/v2");
    hash_bytes(&mut hash, domain);
    hash_bytes(&mut hash, &cut.to_bytes());
    hash.update((previous.len() as u64).to_be_bytes());
    for cid in previous {
        hash_bytes(&mut hash, &cid);
    }
    hash.update(history_root);
    hash_bytes(&mut hash, state_summary);
    hash.finalize().into()
}

/// Commit to the exact candidate set, independently of DAG walk order.
pub fn history_root<'a>(candidates: impl IntoIterator<Item = &'a Cid>) -> [u8; 32] {
    let leaves = sorted_history(candidates);
    fold_history(&leaves, None).0
}

/// Inclusion proof for one CID in a checkpoint's candidate history.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HistoryWitness {
    index: u64,
    count: u64,
    siblings: Vec<[u8; 32]>,
}

impl HistoryWitness {
    pub fn for_cid(candidates: &[Cid], missing: &Cid) -> Option<([u8; 32], Self)> {
        let leaves = sorted_history(candidates);
        let index = leaves.binary_search(&missing.to_bytes()).ok()?;
        let (root, siblings) = fold_history(&leaves, Some(index));
        Some((
            root,
            Self {
                index: index as u64,
                count: leaves.len() as u64,
                siblings,
            },
        ))
    }

    pub fn verify(&self, missing: &Cid, expected: &[u8; 32]) -> bool {
        if self.index >= self.count || self.siblings.len() > 64 {
            return false;
        }
        let mut index = self.index;
        let mut width = self.count;
        let mut hash = history_leaf(&missing.to_bytes());
        for sibling in &self.siblings {
            if width == 1 {
                return false;
            }
            hash = if index % 2 == 1 {
                history_parent(sibling, &hash)
            } else {
                if index + 1 == width && sibling != &hash {
                    return false;
                }
                history_parent(&hash, sibling)
            };
            index /= 2;
            width = width.div_ceil(2);
        }
        width == 1 && seal_history(self.count, Some(&hash)) == *expected
    }
}

/// Finality evidence and an inclusion proof for a CAR checkpoint notice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckpointNoticeEvidence {
    pub checkpoint: Checkpoint,
    pub witness: HistoryWitness,
}

impl CheckpointNoticeEvidence {
    /// Authenticate both the cut and the exact missing CID before applying recovery.
    pub fn verify(
        &self,
        verifier: &dyn CheckpointVerifier,
        cut: &Cid,
        missing: &Cid,
    ) -> Result<()> {
        if missing == cut
            || self.checkpoint.cut != *cut
            || !self.witness.verify(missing, &self.checkpoint.history_root)
        {
            return Err(Error::Other("invalid compaction history witness".into()));
        }
        verifier.verify(&self.checkpoint)
    }
}

fn sorted_history<'a>(candidates: impl IntoIterator<Item = &'a Cid>) -> Vec<Vec<u8>> {
    let mut leaves: Vec<_> = candidates.into_iter().map(Cid::to_bytes).collect();
    leaves.sort_unstable();
    leaves
}

fn history_leaf(cid: &[u8]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update([0]);
    hash.update(cid);
    hash.finalize().into()
}

fn history_parent(left: &[u8; 32], right: &[u8; 32]) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update([1]);
    hash.update(left);
    hash.update(right);
    hash.finalize().into()
}

fn seal_history(count: u64, root: Option<&[u8; 32]>) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"defradb/compaction/history/v1");
    hash.update(count.to_be_bytes());
    if let Some(root) = root {
        hash.update(root);
    }
    hash.finalize().into()
}

fn fold_history(leaves: &[Vec<u8>], mut index: Option<usize>) -> ([u8; 32], Vec<[u8; 32]>) {
    let mut level: Vec<_> = leaves.iter().map(|cid| history_leaf(cid)).collect();
    let mut siblings = Vec::new();
    while level.len() > 1 {
        if let Some(position) = index {
            siblings.push(level.get(position ^ 1).copied().unwrap_or(level[position]));
            index = Some(position / 2);
        }
        level = level
            .chunks(2)
            .map(|pair| history_parent(&pair[0], pair.get(1).unwrap_or(&pair[0])))
            .collect();
    }
    (seal_history(leaves.len() as u64, level.first()), siblings)
}

impl CompactionSlice {
    pub fn history_root(&self, cut: &Cid) -> [u8; 32] {
        history_root(
            self.blocks
                .iter()
                .map(|(cid, _)| cid)
                .filter(|cid| *cid != cut),
        )
    }
}

/// Coordinator that decides whether a proposed local history slice can become
/// a checkpoint. Approval can involve other nodes or an external prover.
#[async_trait::async_trait]
pub trait CompactionAuthority {
    async fn authorize(
        &self,
        cut: &Cid,
        previous: &[Cid],
        state_summary: &[u8],
        slice: &CompactionSlice,
    ) -> Result<CheckpointEvidence>;
}

/// Deployment policy for accepting checkpoint evidence. Implementations must
/// authenticate the cut, prior boundaries, history root and state summary in the deployment's domain.
pub trait CheckpointVerifier {
    fn verify(&self, checkpoint: &Checkpoint) -> Result<()>;
}

impl<V> CheckpointVerifier for &V
where
    V: CheckpointVerifier + ?Sized,
{
    fn verify(&self, checkpoint: &Checkpoint) -> Result<()> {
        (**self).verify(checkpoint)
    }
}

/// Local checkpoint registry. Construct this in the node or embedder with its
/// configured verifier, and keep the write handle off untrusted API surfaces.
pub struct CheckpointStore<'a, V> {
    pub(super) db: &'a DB,
    pub(super) verifier: V,
}

impl<'a, V> CheckpointStore<'a, V>
where
    V: CheckpointVerifier,
{
    pub fn new(db: &'a DB, verifier: V) -> Self {
        Self { db, verifier }
    }

    /// Export a bounded slice before asking the authority to certify it. The
    /// authority runs after the inspection transaction has been released.
    pub async fn certify(
        &self,
        authority: &dyn CompactionAuthority,
        cut: Cid,
        previous: &[Cid],
        limits: SliceLimits,
        state_summary: Vec<u8>,
    ) -> Result<Checkpoint> {
        let slice = self
            .db
            .inspect_compaction_slice(cut, previous, limits)
            .await?;
        let evidence = authority
            .authorize(&cut, previous, &state_summary, &slice)
            .await?;
        let checkpoint = Checkpoint {
            cut,
            previous: previous.to_vec(),
            history_root: slice.history_root(&cut),
            state_summary,
            evidence,
        };
        self.record(&checkpoint, limits).await?;
        Ok(checkpoint)
    }

    /// Record a verified checkpoint for an existing local composite block.
    /// Recording evidence leaves the block graph and GC eligibility unchanged.
    pub async fn record(&self, checkpoint: &Checkpoint, limits: SliceLimits) -> Result<()> {
        if checkpoint.previous.len() > limits.blocks {
            return Err(Error::Other(
                "compaction checkpoint exceeds boundary limit".into(),
            ));
        }
        let mut boundaries = RapidHashSet::new();
        for previous in &checkpoint.previous {
            if *previous == checkpoint.cut || !boundaries.insert(previous) {
                return Err(Error::Other("invalid compaction boundaries".into()));
            }
        }

        self.verifier.verify(checkpoint)?;
        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        let checkpoint_key = key(&checkpoint.cut);
        if let Some(stored) = system.get(&checkpoint_key).await? {
            let stored = decode(&stored)?;
            if stored.cut == checkpoint.cut
                && stored.history_root == checkpoint.history_root
                && stored.state_summary == checkpoint.state_summary
                && stored.evidence == checkpoint.evidence
                && stored.previous.len() == boundaries.len()
                && stored.previous.iter().collect::<RapidHashSet<_>>() == boundaries
            {
                return Ok(());
            }
            return Err(Error::Other("conflicting compaction checkpoint".into()));
        }

        for previous in &checkpoint.previous {
            if system.get(&key(previous)).await?.is_none() {
                return Err(Error::Other("missing prior compaction checkpoint".into()));
            }
        }

        let slice = inspect_slice(
            &txn.blockstore()?,
            checkpoint.cut,
            &checkpoint.previous,
            limits,
        )
        .await?;

        let mut encoded = Vec::new();
        ciborium::into_writer(checkpoint, &mut encoded)
            .map_err(|error| Error::Other(error.to_string()))?;
        let candidates: Vec<_> = slice
            .blocks
            .into_iter()
            .map(|(cid, _)| cid)
            .filter(|cid| *cid != checkpoint.cut)
            .collect();
        if history_root(&candidates) != checkpoint.history_root {
            return Err(Error::Other(
                "checkpoint history commitment mismatch".into(),
            ));
        }
        ensure_notice_fits(checkpoint, candidates.len())?;
        system.set(&checkpoint_key, &encoded).await?;
        encoded.clear();
        ciborium::into_writer(&candidates, &mut encoded)
            .map_err(|error| Error::Other(error.to_string()))?;
        system
            .set(&candidate_key(&checkpoint.cut), &encoded)
            .await?;
        drop(system);
        txn.commit().await
    }

    /// Return the verified slice's ancestor CIDs in parent-before-child order.
    ///
    /// Before removing any candidate, the caller must account for references
    /// from retained history and live heads in the same write transaction.
    pub async fn candidates(&self, cut: &Cid) -> Result<Option<Vec<Cid>>> {
        let txn = self.db.new_txn(true).await?;
        txn.systemstore()?
            .get(&candidate_key(cut))
            .await?
            .map(|bytes| {
                ciborium::from_reader(bytes.as_ref())
                    .map_err(|error| Error::Other(error.to_string()))
            })
            .transpose()
    }

    /// Preview which candidates become unreachable if traversal stops at the cut.
    ///
    /// The caller supplies all roots it wants to preserve. A pruning transaction
    /// must discover and validate those roots itself and protect other owners.
    pub async fn preview_pruning(
        &self,
        cut: &Cid,
        retained_roots: &[Cid],
        limits: SliceLimits,
    ) -> Result<Option<Vec<Cid>>> {
        let txn = self.db.new_txn(true).await?;
        let Some(bytes) = txn.systemstore()?.get(&candidate_key(cut)).await? else {
            return Ok(None);
        };
        let mut candidates: Vec<Cid> = ciborium::from_reader(bytes.as_ref())
            .map_err(|error| Error::Other(error.to_string()))?;
        let mut roots = retained_roots.to_vec();
        roots.push(*cut);
        let retained = super::retained_blocks(&txn.blockstore()?, *cut, &roots, limits).await?;
        candidates.retain(|cid| !retained.contains(cid));
        Ok(Some(candidates))
    }

    /// Preview the checkpoint's effect on a document using one database snapshot.
    ///
    /// A candidate with an unknown owner or another owner is conservatively retained.
    pub async fn preview_document_pruning(
        &self,
        cut: &Cid,
        doc_short_id: u64,
        limits: SliceLimits,
    ) -> Result<Option<Vec<Cid>>> {
        let txn = self.db.new_txn(true).await?;
        plan_pruning(self.db, &txn, cut, doc_short_id, limits).await
    }

    /// Prune blocks behind the active checkpoint and record what replaced them.
    ///
    /// The caller must coordinate peer checkpoint support before pruning.
    /// Ownership and priority records survive to identify rejected replays.
    pub async fn prune_compacted(&self, doc_short_id: u64, limits: SliceLimits) -> Result<usize> {
        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        let Some(raw) = system.get(&active_key(doc_short_id)).await? else {
            return Ok(0);
        };
        let cut = decode_cid(&raw)?;
        let checkpoint = system
            .get(&key(&cut))
            .await?
            .ok_or_else(|| Error::Serialization(format!("missing compaction checkpoint {cut}")))?;
        let checkpoint = decode(&checkpoint)?;
        if checkpoint.cut != cut {
            return Err(Error::Serialization(
                "compaction checkpoint CID mismatch".into(),
            ));
        }
        self.verifier.verify(&checkpoint)?;
        let candidates = plan_pruning(self.db, &txn, &cut, doc_short_id, limits)
            .await?
            .ok_or_else(|| Error::Serialization("missing compaction candidate list".into()))?;
        let blockstore = txn.blockstore()?;
        let mut removed = 0;
        for cid in candidates {
            if blockstore.get(&cid.to_bytes()).await?.is_none() {
                continue;
            }
            system
                .set(&super::removed_key(doc_short_id, &cid), &cut.to_bytes())
                .await?;
            blockstore.delete(&cid.to_bytes()).await?;
            removed += 1;
        }
        drop(blockstore);
        drop(system);
        txn.commit().await?;
        Ok(removed)
    }

    /// Activate a previously recorded checkpoint for this document.
    ///
    /// Each replacement must name the active cut as a prior boundary. The same
    /// checkpoint may be installed again after an uncertain commit.
    pub async fn activate_document_checkpoint(
        &self,
        cut: &Cid,
        doc_short_id: u64,
        limits: SliceLimits,
    ) -> Result<()> {
        use crate::{block::heads::document, docid::map};

        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        let raw = system
            .get(&key(cut))
            .await?
            .ok_or_else(|| Error::Other("compaction checkpoint has not been recorded".into()))?;
        let checkpoint = decode(&raw)?;
        if checkpoint.cut != *cut {
            return Err(Error::Serialization(
                "compaction checkpoint CID mismatch".into(),
            ));
        }
        self.verifier.verify(&checkpoint)?;
        let active_key = active_key(doc_short_id);
        if let Some(raw) = system.get(&active_key).await? {
            let previous = decode_cid(&raw)?;
            if previous == *cut {
                return Ok(());
            }
            if !checkpoint.previous.contains(&previous) {
                return Err(Error::Other(
                    "compaction checkpoint skips the active cut".into(),
                ));
            }
        }

        let doc_id = map::get_doc_id(&system, doc_short_id)
            .await?
            .ok_or_else(|| Error::Other("compaction document lookup failed".into()))?;
        if !map::owns_block(&system, &cut.to_string(), &doc_id).await? {
            return Err(Error::Other(
                "compaction cut belongs to another document".into(),
            ));
        }
        let heads = txn.headstore()?;
        let live = read_validated_heads(&heads, &document::set_key(doc_short_id)).await?;
        require_common_cut(&txn.blockstore()?, &live, *cut, limits).await?;
        system.set(&active_key, &cut.to_bytes()).await?;
        drop(heads);
        drop(system);
        txn.commit().await
    }

    pub async fn active_document_cut(&self, doc_short_id: u64) -> Result<Option<Cid>> {
        let txn = self.db.new_txn(true).await?;
        txn.systemstore()?
            .get(&active_key(doc_short_id))
            .await?
            .map(|bytes| decode_cid(&bytes))
            .transpose()
    }

    /// Verify and stage evidence for a specific missing CID from a sync request.
    ///
    /// Staging is separate from activation so receipt of a notice cannot advance
    /// a document or overwrite its current state.
    pub async fn stage_car_checkpoint(
        &self,
        requested: &Cid,
        notice: &defra_core::car::CarCheckpoint,
    ) -> Result<()> {
        if *requested != notice.missing
            || notice.evidence.len() > defra_core::car::CAR_MAX_CHECKPOINT_BYTES
        {
            return Err(Error::Other(
                "checkpoint notice differs from the sync request".into(),
            ));
        }
        let mut input = notice.evidence.as_slice();
        let evidence: CheckpointNoticeEvidence = ciborium::from_reader(&mut input)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        if !input.is_empty() {
            return Err(Error::Serialization(
                "trailing checkpoint notice bytes".into(),
            ));
        }
        evidence.verify(&self.verifier, &notice.cut, requested)?;

        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        if let Some(stored) = read_staged(&system, requested, &notice.cut).await? {
            if stored == evidence {
                return Ok(());
            }
            return Err(Error::Other(
                "conflicting staged checkpoint evidence".into(),
            ));
        }
        if let Some(stored) = system.get(&key(&notice.cut)).await? {
            if decode(&stored)? != evidence.checkpoint {
                return Err(Error::Other("conflicting installed checkpoint".into()));
            }
        }
        let pending_key = notice_key(STAGED_NOTICE_PREFIX, requested, &notice.cut);
        let mut pending = pending_notices(&system).await?;
        if pending.len() >= MAX_STAGED_NOTICES {
            if let Some(oldest) = pending.pop_front() {
                system.delete(&oldest).await?;
            }
        }
        system.set(&pending_key, &notice.evidence).await?;
        pending.push_back(pending_key);
        write_cbor(&system, STAGED_NOTICE_QUEUE, &pending).await?;
        drop(system);
        txn.commit().await
    }

    pub async fn staged_checkpoint(
        &self,
        missing: &Cid,
        cut: &Cid,
    ) -> Result<Option<CheckpointNoticeEvidence>> {
        let txn = self.db.new_txn(true).await?;
        let Some(evidence) = read_staged(&txn.systemstore()?, missing, cut).await? else {
            return Ok(None);
        };
        evidence.verify(&self.verifier, cut, missing)?;
        Ok(Some(evidence))
    }

    /// Find checkpoint cuts advertised for an exact missing block. Read the
    /// chosen notice with `staged_checkpoint` to verify its current evidence.
    pub async fn staged_checkpoint_cuts(&self, missing: &Cid, limit: usize) -> Result<Vec<Cid>> {
        use storage::corekv::IterOptions;

        let txn = self.db.new_txn(true).await?;
        let system = txn.systemstore()?;
        let mut cuts = std::collections::BTreeSet::new();
        for namespace in [STAGED_NOTICE_PREFIX, INSTALLED_WITNESS_PREFIX] {
            let prefix = notice_prefix(namespace, missing);
            let mut keys = system
                .iterator(
                    IterOptions::new()
                        .with_prefix(prefix.clone())
                        .with_keys_only(true),
                )
                .await?;
            while let Some(pair) = keys.next().await? {
                cuts.insert(decode_cid(&pair.key[prefix.len()..])?);
                if cuts.len() > limit {
                    keys.close().await?;
                    return Err(Error::Other("staged checkpoint cuts exceed limit".into()));
                }
            }
            keys.close().await?;
        }
        Ok(cuts.into_iter().collect())
    }

    /// Restore a staged checkpoint into an empty document history, or register
    /// another missing ancestor of the same active cut.
    ///
    /// The deployment's installer decodes the certified state summary and
    /// installs the document, indexes and heads through the supplied transaction.
    /// A peer with local edits must reconcile them before invoking this hook.
    pub async fn restore_staged_checkpoint<F>(
        &self,
        missing: &Cid,
        cut: &Cid,
        doc_short_id: u64,
        install: F,
    ) -> Result<()>
    where
        F: RestoreCheckpointInstall,
    {
        self.restore_staged_checkpoint_with_profile(
            StagedRestoreRequest {
                missing,
                cut,
                doc_short_id,
                profile: defra_core::BlockCidProfile::Sha2_256,
                allow_advance: false,
            },
            |txn, checkpoint, _| install(txn, checkpoint),
            |_, _| Box::pin(async { Ok(()) }),
        )
        .await
    }

    pub(super) async fn restore_staged_checkpoint_with_profile<F, Validate>(
        &self,
        request: StagedRestoreRequest<'_>,
        install: F,
        validate: Validate,
    ) -> Result<()>
    where
        F: RestoreCheckpointProfileInstall,
        Validate: RestoreCheckpointProfileValidate,
    {
        use crate::{block::heads::document, docid::map};

        let StagedRestoreRequest {
            missing,
            cut,
            doc_short_id,
            profile,
            allow_advance,
        } = request;

        let txn = self.db.new_txn(false).await?;
        let system = txn.systemstore()?;
        let heads = txn.headstore()?;
        let active = active_key(doc_short_id);
        let active_cut = system
            .get(&active)
            .await?
            .map(|raw| decode_cid(&raw))
            .transpose()?;
        let historical = match active_cut {
            Some(active_cut) if active_cut != *cut => {
                installed_cut_descends_from(&system, active_cut, *cut).await?
            }
            _ => false,
        };
        let already_active = active_cut.is_some();
        if already_active
            && super::compacted_at(&system, doc_short_id, missing).await? == Some(*cut)
        {
            return Ok(());
        }
        let head_key = document::set_key(doc_short_id);
        if !already_active
            && read_validated_heads(&heads, &head_key)
                .await?
                .live()
                .next()
                .is_some()
        {
            return Err(Error::Other(
                "checkpoint restoration would overwrite live history".into(),
            ));
        }

        let evidence = read_staged(&system, missing, cut)
            .await?
            .ok_or_else(|| Error::Other("checkpoint notice has not been staged".into()))?;
        evidence.verify(&self.verifier, cut, missing)?;
        let checkpoint = &evidence.checkpoint;
        validate(&txn, checkpoint).await?;
        let predecessor =
            if let Some(prior) = active_cut.filter(|prior| prior != cut && !historical) {
                if !allow_advance || !checkpoint.previous.contains(&prior) {
                    return Err(Error::Other(
                        "checkpoint does not extend the active cut".into(),
                    ));
                }
                let raw = system.get(&key(&prior)).await?.ok_or_else(|| {
                    Error::Serialization(format!("missing compaction checkpoint {prior}"))
                })?;
                let prior_checkpoint = decode(&raw)?;
                if prior_checkpoint.cut != prior {
                    return Err(Error::Serialization(
                        "compaction checkpoint CID mismatch".into(),
                    ));
                }
                Some(prior_checkpoint)
            } else {
                None
            };
        let replaces_state = !already_active || predecessor.is_some();
        let blockstore = txn.blockstore()?;
        if blockstore.has(&missing.to_bytes()).await? {
            return Err(Error::Other(
                "checkpoint would mark a present block as removed".into(),
            ));
        }
        if replaces_state {
            let raw = blockstore.get(&cut.to_bytes()).await?.ok_or_else(|| {
                Error::Other("checkpoint cut block must be fetched before restore".into())
            })?;
            super::snapshot::verify_checkpoint_block(cut, &raw, profile)?;
            let block = defra_core::Block::from_dag_cbor(&raw)
                .map_err(|error| Error::Serialization(error.to_string()))?;
            if !matches!(block.delta, defra_core::CrdtDelta::Composite(_)) {
                return Err(Error::Other(
                    "checkpoint cut must be a composite block".into(),
                ));
            }

            install(&txn, checkpoint, predecessor.as_ref()).await?;
        }
        let doc_id = map::get_doc_id(&system, doc_short_id)
            .await?
            .ok_or_else(|| {
                Error::Other("checkpoint installer omitted the document identity".into())
            })?;
        if historical {
            // The active checkpoint already covers this cut. Preserve its
            // witness without replaying older state into the live document.
            let snapshot =
                super::snapshot::LwwCheckpointSnapshot::from_checkpoint(checkpoint, &doc_id)?;
            let raw = blockstore.get(&cut.to_bytes()).await?.ok_or_else(|| {
                Error::Other("historical checkpoint cut must be fetched before restore".into())
            })?;
            super::snapshot::verify_checkpoint_block(cut, &raw, profile)?;
            let block = defra_core::Block::from_dag_cbor(&raw)
                .map_err(|error| Error::Serialization(error.to_string()))?;
            if !matches!(&block.delta, defra_core::CrdtDelta::Composite(delta) if delta.collection_version_id == snapshot.collection_version)
            {
                return Err(Error::Other(
                    "historical checkpoint cut differs from its snapshot".into(),
                ));
            }
            map::set_block_doc_id_mapping(&system, &cut.to_string(), &doc_id).await?;
            use storage::{corekv::Key, keys::blockstore::ToMergeIndexKey};
            blockstore
                .delete(&ToMergeIndexKey::new(*cut).bytes())
                .await?;
        } else if !map::owns_block(&system, &cut.to_string(), &doc_id).await?
            || (replaces_state
                && !read_validated_heads(&heads, &head_key)
                    .await?
                    .is_live(&document::name("C", cut)))
        {
            return Err(Error::Other(
                "checkpoint installer omitted the certified head".into(),
            ));
        }

        let checkpoint_key = key(cut);
        if let Some(stored) = system.get(&checkpoint_key).await? {
            if decode(&stored)? != *checkpoint {
                return Err(Error::Other("conflicting restored checkpoint".into()));
            }
        } else if already_active && !historical && predecessor.is_none() {
            return Err(Error::Serialization(
                "active checkpoint data is missing".into(),
            ));
        } else {
            write_cbor(&system, &checkpoint_key, checkpoint).await?;
        }
        let pending_key = notice_key(STAGED_NOTICE_PREFIX, missing, cut);
        let mut pending = pending_notices(&system).await?;
        pending.retain(|key| key != &pending_key);
        system.delete(&pending_key).await?;
        write_cbor(&system, STAGED_NOTICE_QUEUE, &pending).await?;
        write_cbor(
            &system,
            &notice_key(INSTALLED_WITNESS_PREFIX, missing, cut),
            &evidence.witness,
        )
        .await?;
        map::set_block_doc_id_mapping(&system, &missing.to_string(), &doc_id).await?;
        system
            .set(&super::removed_key(doc_short_id, missing), &cut.to_bytes())
            .await?;
        if !historical {
            system.set(&active, &cut.to_bytes()).await?;
        }
        drop(blockstore);
        drop(heads);
        drop(system);
        txn.commit().await
    }

    /// Resolve a removed block to the checkpoint and evidence used in its place.
    ///
    /// The replication caller must authorize access to this document before
    /// returning the checkpoint or its state summary to a peer.
    pub async fn checkpoint_for_removed_block(
        &self,
        doc_short_id: u64,
        missing: &Cid,
    ) -> Result<Option<Checkpoint>> {
        let txn = self.db.new_txn(true).await?;
        if txn.blockstore()?.get(&missing.to_bytes()).await?.is_some() {
            return Ok(None);
        }
        let system = txn.systemstore()?;
        let Some(cut) = super::compacted_at(&system, doc_short_id, missing).await? else {
            return Ok(None);
        };
        let raw = system
            .get(&key(&cut))
            .await?
            .ok_or_else(|| Error::Serialization(format!("missing compaction checkpoint {cut}")))?;
        let checkpoint = decode(&raw)?;
        if checkpoint.cut != cut {
            return Err(Error::Serialization(
                "compaction checkpoint CID mismatch".into(),
            ));
        }
        self.verifier.verify(&checkpoint)?;
        Ok(Some(checkpoint))
    }

    pub async fn get(&self, cut: &Cid) -> Result<Option<Checkpoint>> {
        let txn = self.db.new_txn(true).await?;
        txn.systemstore()?
            .get(&key(cut))
            .await?
            .map(|bytes| decode(&bytes))
            .transpose()
    }
}

impl DB {
    /// Read the stored checkpoint evidence for a removed, singly owned block.
    /// Callers serving peers must authorize both the removed block and the cut.
    pub async fn compaction_checkpoint_for_block(
        &self,
        missing: &Cid,
    ) -> Result<Option<(Cid, Vec<u8>)>> {
        let txn = self.new_txn(true).await?;
        if txn.blockstore()?.has(&missing.to_bytes()).await? {
            return Ok(None);
        }
        let system = txn.systemstore()?;
        let Some((_, cut)) = super::compacted_document_block(&system, missing).await? else {
            return Ok(None);
        };
        let raw = system
            .get(&key(&cut))
            .await?
            .ok_or_else(|| Error::Serialization(format!("missing compaction checkpoint {cut}")))?;
        let checkpoint = decode(&raw)?;
        let Some(encoded_candidates) = system.get(&candidate_key(&cut)).await? else {
            // A restored node holds the received inclusion witness rather than
            // the full candidate list. It can still serve the same evidence.
            return read_staged(&system, missing, &cut)
                .await?
                .map(|evidence| encode_cbor(&evidence).map(|bytes| (cut, bytes)))
                .transpose();
        };
        let candidates: Vec<Cid> = ciborium::from_reader(encoded_candidates.as_ref())
            .map_err(|error| Error::Serialization(error.to_string()))?;
        let (root, witness) = HistoryWitness::for_cid(&candidates, missing).ok_or_else(|| {
            Error::Serialization("removed block missing from checkpoint history".into())
        })?;
        if checkpoint.cut != cut || checkpoint.history_root != root {
            return Err(Error::Serialization(
                "compaction checkpoint commitment mismatch".into(),
            ));
        }
        let evidence = CheckpointNoticeEvidence {
            checkpoint,
            witness,
        };
        let mut bytes = Vec::new();
        ciborium::into_writer(&evidence, &mut bytes)
            .map_err(|error| Error::Serialization(error.to_string()))?;
        Ok(Some((cut, bytes)))
    }
}

async fn installed_cut_descends_from(
    system: &crate::NamespaceView,
    active: Cid,
    earlier: Cid,
) -> Result<bool> {
    const MAX_PRIOR_CUTS: usize = 128;
    let mut visited = RapidHashSet::new();
    let mut pending = vec![active];
    while let Some(cut) = pending.pop() {
        if visited.contains(&cut) {
            continue;
        }
        if visited.len() >= MAX_PRIOR_CUTS {
            return Err(Error::Other(
                "checkpoint ancestry exceeds its lookup limit".into(),
            ));
        }
        visited.insert(cut);
        let Some(raw) = system.get(&key(&cut)).await? else {
            continue;
        };
        let checkpoint = decode(&raw)?;
        if checkpoint.cut != cut {
            return Err(Error::Serialization(
                "compaction checkpoint CID mismatch".into(),
            ));
        }
        if checkpoint.previous.contains(&earlier) {
            return Ok(true);
        }
        if pending.len().saturating_add(checkpoint.previous.len()) > MAX_PRIOR_CUTS {
            return Err(Error::Other(
                "checkpoint ancestry exceeds its lookup limit".into(),
            ));
        }
        pending.extend(checkpoint.previous);
    }
    Ok(false)
}

async fn require_common_cut(
    blocks: &crate::NamespaceView,
    heads: &storage::merge::head_set::Set,
    cut: Cid,
    limits: SliceLimits,
) -> Result<()> {
    let mut roots = Vec::new();
    for (key, _) in heads.live() {
        let (field, cid) = crate::block::heads::document::parse_name(key)
            .ok_or_else(|| Error::Serialization("malformed compaction head name".into()))?;
        if field == "C" {
            roots.push(cid);
        }
    }
    if !super::is_common_composite_cut(blocks, cut, &roots, limits).await? {
        return Err(Error::Other(
            "checkpoint cut is not an ancestor of every live composite head".into(),
        ));
    }
    Ok(())
}

async fn plan_pruning(
    db: &DB,
    txn: &crate::txn::DbTxn,
    cut: &Cid,
    doc_short_id: u64,
    limits: SliceLimits,
) -> Result<Option<Vec<Cid>>> {
    use crate::{block::heads, docid::map};
    use storage::{corekv::Key, keys::headstore::HeadstoreColSetKey};
    let system = txn.systemstore()?;
    let Some(bytes) = system.get(&candidate_key(cut)).await? else {
        return Ok(None);
    };
    let Some(doc_id) = map::get_doc_id(&system, doc_short_id).await? else {
        return Err(Error::Other("compaction document lookup failed".into()));
    };
    if !map::owns_block(&system, &cut.to_string(), &doc_id).await? {
        return Err(Error::Other(
            "compaction cut belongs to another document".into(),
        ));
    }
    let doc_ref = map::get_doc_ref(&system, &doc_id)
        .await?
        .filter(|doc_ref| doc_ref.doc_short_id == doc_short_id)
        .ok_or_else(|| Error::Other("compaction document lookup failed".into()))?;
    let headstore = txn.headstore()?;
    let doc_heads =
        read_validated_heads(&headstore, &heads::document::set_key(doc_short_id)).await?;
    let roots = heads::document::live_cids(&doc_heads);
    if roots.is_empty() {
        return Err(Error::Other("compaction document has no live heads".into()));
    }
    let collection_key = HeadstoreColSetKey::new(doc_ref.collection_short_id).bytes();
    let collection_set = read_validated_heads(&headstore, &collection_key).await?;
    let collection_heads = heads::CollectionHeads::of(&collection_set);
    let blockstore = txn.blockstore()?;
    require_common_cut(&blockstore, &doc_heads, *cut, limits).await?;
    let candidates: Vec<Cid> =
        ciborium::from_reader(bytes.as_ref()).map_err(|error| Error::Other(error.to_string()))?;
    if candidates.len() > limits.blocks {
        return Err(Error::Other(
            "compaction candidate count exceeds block limit".into(),
        ));
    }
    let mut retained = super::retained_blocks(&blockstore, *cut, &roots, limits).await?;
    if !collection_heads.live.is_empty() {
        let checkpoint = system
            .get(&key(cut))
            .await?
            .map(|encoded| decode(&encoded))
            .transpose()?
            .ok_or_else(|| Error::Serialization(format!("missing compaction checkpoint {cut}")))?;
        let snapshot =
            super::snapshot::LwwCheckpointSnapshot::from_checkpoint(&checkpoint, &doc_id).ok();
        let mut replaceable = RapidHashSet::new();
        let mut version = "";
        if let Some(snapshot) = snapshot.as_ref() {
            version = &snapshot.collection_version;
            if let Some(schema) = super::checkpoint_collection_schema(&system, version).await? {
                if schema.root_id == doc_ref.collection_short_id
                    && schema.governance_root.is_none()
                    && db.effective_policy_for_version(&schema)?.is_none()
                    && super::collection_roots_reach_cut(
                        &blockstore,
                        &collection_heads.live,
                        *cut,
                        version,
                        limits,
                    )
                    .await?
                {
                    replaceable.extend(candidates.iter().copied());
                }
            }
        }
        let scope = super::CollectionRetention {
            system: &system,
            root_id: doc_ref.collection_short_id,
            version,
            replaceable: &replaceable,
        };
        retained.extend(
            super::retained_history(
                &blockstore,
                *cut,
                &collection_heads.live,
                limits,
                Some(scope),
            )
            .await?,
        );
    }
    let pending_roots = pending_merge_roots(&blockstore, limits.blocks).await?;
    if !pending_roots.is_empty() {
        retained.extend(super::retained_blocks(&blockstore, *cut, &pending_roots, limits).await?);
    }
    let mut protected_roots = Vec::new();
    for cid in &candidates {
        if retained.contains(cid) {
            continue;
        }
        if !map::block_exclusively_owned_by(&system, &cid.to_string(), &doc_id).await? {
            protected_roots.push(*cid);
        }
    }
    retain_candidate_ancestors(
        &blockstore,
        &candidates,
        protected_roots,
        &mut retained,
        limits,
    )
    .await?;
    Ok(Some(
        candidates
            .into_iter()
            .filter(|cid| !retained.contains(cid))
            .collect(),
    ))
}

fn ensure_notice_fits(checkpoint: &Checkpoint, candidate_count: usize) -> Result<()> {
    if candidate_count == 0 {
        return Ok(());
    }
    let depth = (candidate_count - 1)
        .checked_ilog2()
        .map_or(0, |depth| depth + 1);
    let evidence = CheckpointNoticeEvidence {
        checkpoint: checkpoint.clone(),
        witness: HistoryWitness {
            index: (candidate_count - 1) as u64,
            count: candidate_count as u64,
            // CBOR encodes each of these bytes at its largest width.
            siblings: vec![[u8::MAX; 32]; depth as usize],
        },
    };
    let mut bytes = Vec::new();
    ciborium::into_writer(&evidence, &mut bytes)
        .map_err(|error| Error::Serialization(error.to_string()))?;
    if bytes.len() > defra_core::car::CAR_MAX_CHECKPOINT_BYTES {
        return Err(Error::Other(
            "checkpoint exceeds the sync notice byte limit".into(),
        ));
    }
    Ok(())
}

pub(super) async fn pending_merge_roots(
    store: &crate::NamespaceView,
    limit: usize,
) -> Result<Vec<Cid>> {
    use storage::{corekv::IterOptions, keys::blockstore::ToMergeIndexKey};

    let mut roots = Vec::new();
    let mut pending = store
        .iterator(
            IterOptions::new()
                .with_prefix(ToMergeIndexKey::merge_prefix())
                .with_keys_only(true)
                .with_validation(true),
        )
        .await?;
    while let Some(pair) = pending.next().await? {
        if roots.len() == limit {
            return Err(Error::Other(
                "pending merges exceed checkpoint block limit".into(),
            ));
        }
        let key = ToMergeIndexKey::from_bytes(&pair.key).map_err(Error::Storage)?;
        roots.push(key.cid);
    }
    pending.close().await?;
    Ok(roots)
}

async fn retain_candidate_ancestors(
    blockstore: &crate::NamespaceView,
    candidates: &[Cid],
    mut pending: Vec<Cid>,
    retained: &mut RapidHashSet<Cid>,
    limits: SliceLimits,
) -> Result<()> {
    let candidates: RapidHashSet<_> = candidates.iter().copied().collect();
    let mut bytes_left = limits.bytes;
    while let Some(cid) = pending.pop() {
        if !retained.insert(cid) {
            continue;
        }
        let (_, block) = super::read_bounded_block(blockstore, &cid, &mut bytes_left).await?;
        pending.extend(
            super::history_links(&block)
                .into_iter()
                .filter(|parent| candidates.contains(parent) && !retained.contains(parent)),
        );
    }
    Ok(())
}

pub(super) async fn read_validated_heads(
    headstore: &crate::NamespaceView,
    key: &[u8],
) -> Result<storage::merge::head_set::Set> {
    use storage::merge::head_set::Set;
    headstore
        .get(key)
        .await?
        .map(|bytes| {
            Set::read(&bytes)
                .ok_or_else(|| Error::Serialization("malformed compaction head set".into()))
        })
        .transpose()
        .map(Option::unwrap_or_default)
}

fn key(cut: &Cid) -> Vec<u8> {
    let mut key = b"/compaction/checkpoint/v1/".to_vec();
    key.extend(cut.to_bytes());
    key
}

fn candidate_key(cut: &Cid) -> Vec<u8> {
    let mut key = b"/compaction/candidates/v1/".to_vec();
    key.extend(cut.to_bytes());
    key
}

fn encode_cbor(value: &impl Serialize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    ciborium::into_writer(value, &mut bytes)
        .map_err(|error| Error::Serialization(error.to_string()))?;
    Ok(bytes)
}

async fn write_cbor(
    system: &crate::NamespaceView,
    key: &[u8],
    value: &impl Serialize,
) -> Result<()> {
    system.set(key, &encode_cbor(value)?).await?;
    Ok(())
}

async fn read_staged(
    system: &crate::NamespaceView,
    missing: &Cid,
    cut: &Cid,
) -> Result<Option<CheckpointNoticeEvidence>> {
    if let Some(witness) = system
        .get(&notice_key(INSTALLED_WITNESS_PREFIX, missing, cut))
        .await?
    {
        let bytes = system
            .get(&key(cut))
            .await?
            .ok_or_else(|| Error::Serialization(format!("missing installed checkpoint {cut}")))?;
        return Ok(Some(CheckpointNoticeEvidence {
            checkpoint: decode(&bytes)?,
            witness: ciborium::from_reader(witness.as_ref())
                .map_err(|error| Error::Serialization(error.to_string()))?,
        }));
    }
    system
        .get(&notice_key(STAGED_NOTICE_PREFIX, missing, cut))
        .await?
        .map(|bytes| {
            ciborium::from_reader(bytes.as_ref())
                .map_err(|error| Error::Serialization(error.to_string()))
        })
        .transpose()
}

const STAGED_NOTICE_PREFIX: &[u8] = b"/compaction/staged/notice/";
const STAGED_NOTICE_QUEUE: &[u8] = b"/compaction/staged/queue";
const INSTALLED_WITNESS_PREFIX: &[u8] = b"/compaction/witness/";
const MAX_STAGED_NOTICES: usize = 64;

async fn pending_notices(
    system: &crate::NamespaceView,
) -> Result<std::collections::VecDeque<Vec<u8>>> {
    let Some(bytes) = system.get(STAGED_NOTICE_QUEUE).await? else {
        return Ok(Default::default());
    };
    ciborium::from_reader(bytes.as_ref()).map_err(|error| Error::Serialization(error.to_string()))
}

fn notice_prefix(namespace: &[u8], missing: &Cid) -> Vec<u8> {
    let mut key = namespace.to_vec();
    key.extend(missing.to_bytes());
    key
}

fn notice_key(namespace: &[u8], missing: &Cid, cut: &Cid) -> Vec<u8> {
    let mut key = notice_prefix(namespace, missing);
    key.extend(cut.to_bytes());
    key
}

pub(crate) async fn active_checkpoint(
    txn: &crate::txn::DbTxn,
    doc_short_id: u64,
) -> Result<Option<Checkpoint>> {
    let system = txn.systemstore()?;
    let Some(active) = system.get(&active_key(doc_short_id)).await? else {
        return Ok(None);
    };
    let cut = decode_cid(&active)?;
    let bytes = system
        .get(&key(&cut))
        .await?
        .ok_or_else(|| Error::Serialization(format!("missing compaction checkpoint {cut}")))?;
    let checkpoint = decode(&bytes)?;
    if checkpoint.cut != cut {
        return Err(Error::Serialization(
            "compaction checkpoint CID mismatch".into(),
        ));
    }
    Ok(Some(checkpoint))
}

fn active_key(doc_short_id: u64) -> Vec<u8> {
    let mut key = b"/compaction/active/v1/".to_vec();
    key.extend(doc_short_id.to_be_bytes());
    key
}

fn decode_cid(bytes: &[u8]) -> Result<Cid> {
    Cid::try_from(bytes).map_err(|error| Error::Serialization(error.to_string()))
}

fn decode(bytes: &[u8]) -> Result<Checkpoint> {
    ciborium::from_reader(bytes).map_err(|error| Error::Other(error.to_string()))
}

#[cfg(test)]
mod pruning_tests {
    use super::*;
    use defra_core::{Block, CompositeDeltaPayload, CrdtDelta};

    #[test]
    fn protected_candidates_keep_their_parents_but_stop_at_the_previous_boundary() {
        workers::block_on(async {
            let db = DB::new(storage::RegolithStore::in_memory().unwrap()).unwrap();
            let txn = db.new_txn(false).await.unwrap();
            let blocks = txn.blockstore().unwrap();
            let prior_cut = Cid::default();
            let mut candidates = Vec::new();
            for (priority, parents) in [(1, vec![prior_cut]), (2, vec![]), (3, vec![])] {
                let parents = if priority == 2 {
                    vec![candidates[0]]
                } else {
                    parents
                };
                let block = Block::new(
                    CrdtDelta::Composite(CompositeDeltaPayload {
                        collection_version_id: "collection".into(),
                        priority,
                        status: 1,
                    }),
                    parents,
                    vec![],
                );
                let cid = block.generate_cid().unwrap();
                blocks
                    .set(&cid.to_bytes(), &block.to_dag_cbor().unwrap())
                    .await
                    .unwrap();
                candidates.push(cid);
            }
            let mut retained = RapidHashSet::new();
            retain_candidate_ancestors(
                &blocks,
                &candidates,
                vec![candidates[1]],
                &mut retained,
                SliceLimits {
                    blocks: 3,
                    bytes: 4096,
                },
            )
            .await
            .unwrap();
            assert_eq!(
                retained,
                [candidates[0], candidates[1]].into_iter().collect()
            );
        })
        .unwrap();
    }
}
