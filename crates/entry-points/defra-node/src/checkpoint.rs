//! Vera evidence verification for the DefraDB checkpoint store.

use cid::Cid;
use db::block::compaction::{
    checkpoint_digest, history_root, Checkpoint, CheckpointEvidence, CheckpointVerifier,
    CollectionTombstoneWatermark, CompactionAuthority, CompactionSlice, SliceLimits,
};
use vera::checkpoint::{BlsSigner, CheckpointPublisher, FinalityTrust, ProofClient, VeraClient};

/// Verifies that the configured Vera publisher finalized this checkpoint statement.
pub struct VeraCheckpointVerifier<T> {
    domain: Vec<u8>,
    publisher: CheckpointPublisher,
    trust: T,
    minimum_height: u64,
}

impl<T> VeraCheckpointVerifier<T> {
    pub fn new(
        domain: Vec<u8>,
        publisher: CheckpointPublisher,
        trust: T,
        minimum_height: u64,
    ) -> Self {
        Self {
            domain,
            publisher,
            trust,
            minimum_height,
        }
    }
}

/// Publishes a single statement already approved by the deployment's compaction policy.
pub struct VeraCheckpointAuthority<'a, T> {
    verifier: &'a VeraCheckpointVerifier<T>,
    client: &'a VeraClient,
    proof_client: &'a ProofClient,
    signer: &'a BlsSigner,
    approved_digest: [u8; 32],
}

impl<'a, T> VeraCheckpointAuthority<'a, T> {
    pub fn new(
        verifier: &'a VeraCheckpointVerifier<T>,
        client: &'a VeraClient,
        proof_client: &'a ProofClient,
        signer: &'a BlsSigner,
        approved_digest: [u8; 32],
    ) -> Self {
        Self {
            verifier,
            client,
            proof_client,
            signer,
            approved_digest,
        }
    }
}

impl<T> VeraCheckpointAuthority<'_, T>
where
    T: FinalityTrust + Sync,
{
    /// Publish finalized evidence for a collection watermark approved by the
    /// deployment's compaction policy.
    pub async fn certify_collection_watermark<S>(
        &self,
        source: &db::DB<S>,
        collection_name: &str,
        cut: Cid,
        watermark: &CollectionTombstoneWatermark,
        limits_per_document: SliceLimits,
    ) -> db::Result<Checkpoint>
    where
        S: storage::corekv::Store,
    {
        if !watermark
            .tombstones
            .iter()
            .any(|entry| entry.deleted_head == cut)
        {
            return Err(db::Error::Other(
                "the checkpoint cut is not a certified deletion head".into(),
            ));
        }
        let state_summary = watermark.encode()?;
        let collection = source
            .get_collection(collection_name)?
            .ok_or_else(|| db::Error::CollectionNotFound(collection_name.to_owned()))?;
        if collection.collection_id() != watermark.collection_id {
            return Err(db::Error::Other(
                "watermark belongs to another collection".into(),
            ));
        }
        for entry in &watermark.tombstones {
            let id = db::DocID::from_string(&entry.document_id)
                .map_err(|error| db::Error::InvalidDocument(error.to_string()))?;
            let prepared = source
                .prepare_finalized_tombstone(
                    collection_name,
                    &id,
                    &entry.covered_heads,
                    limits_per_document,
                )
                .await?;
            if &prepared != entry {
                return Err(db::Error::Other(
                    "watermark differs from the stored deletion".into(),
                ));
            }
        }
        let history_root = history_root(std::iter::empty::<&Cid>());
        let evidence = self
            .publish(&cut, &[], &history_root, &state_summary)
            .await?;
        Ok(Checkpoint {
            cut,
            previous: Vec::new(),
            history_root,
            state_summary,
            evidence,
        })
    }

    async fn publish(
        &self,
        cut: &Cid,
        previous: &[Cid],
        history_root: &[u8; 32],
        state_summary: &[u8],
    ) -> db::Result<CheckpointEvidence> {
        let verifier = self.verifier;
        let digest =
            checkpoint_digest(&verifier.domain, cut, previous, history_root, state_summary);
        if digest != self.approved_digest {
            return Err(db::Error::Other(
                "checkpoint statement was not approved".into(),
            ));
        }
        let evidence = verifier
            .publisher
            .publish(
                self.client,
                self.proof_client,
                self.signer,
                &verifier.trust,
                verifier.minimum_height,
                &digest,
            )
            .await
            .map_err(|error| db::Error::Other(error.to_string()))?;
        Ok(CheckpointEvidence::AuthoritySigned(evidence))
    }
}

#[async_trait::async_trait]
impl<T> CompactionAuthority for VeraCheckpointAuthority<'_, T>
where
    T: FinalityTrust + Sync,
{
    async fn authorize(
        &self,
        cut: &Cid,
        previous: &[Cid],
        state_summary: &[u8],
        slice: &CompactionSlice,
    ) -> db::Result<CheckpointEvidence> {
        self.publish(cut, previous, &slice.history_root(cut), state_summary)
            .await
    }
}

impl<T> CheckpointVerifier for VeraCheckpointVerifier<T>
where
    T: FinalityTrust,
{
    fn verify(&self, checkpoint: &Checkpoint) -> db::Result<()> {
        let CheckpointEvidence::AuthoritySigned(evidence) = &checkpoint.evidence else {
            return Err(db::Error::Other(
                "checkpoint requires Vera authority evidence".into(),
            ));
        };
        let digest = checkpoint_digest(
            &self.domain,
            &checkpoint.cut,
            &checkpoint.previous,
            &checkpoint.history_root,
            &checkpoint.state_summary,
        );
        self.publisher
            .verify(&self.trust, self.minimum_height, &digest, evidence)
            .map_err(|error| db::Error::Other(error.to_string()))
    }
}
