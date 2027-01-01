//! The receive-path checks on pushed documents: when a push arrives, before
//! its head is stored or anything fetched, a refusal its sender is answered
//! with and then the silent skip; and one on a fetched CAR, before its
//! blocks are imported. `proofs/tla/ReceiveGate.tla` models them.

use super::SyncCoordinator;
use crate::error::Error;
use crate::message::PushLogBroadcast;
use crate::sync::manager::SyncManager;
use crate::sync::receive_gate::{ArrivalRefusal, CarBlocks, GateBlocks, SharedReceiveGate};
use async_trait::async_trait;
use blockstore::{verify_block_cid, Blockstore};
use bytes::Bytes;
use cid::Cid;
use defra_core::block::CrdtDelta;
use defra_core::Block;
use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};

const CAR_CHECK_PAGE: usize = 128;

/// Blocks this node already stores.
struct StoredBlocks<'a>(&'a dyn Blockstore);

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl GateBlocks for StoredBlocks<'_> {
    async fn block(&self, cid: &Cid) -> Option<Bytes> {
        self.0.get(cid).await.ok().flatten()
    }
}

impl SyncManager {
    pub(crate) async fn collection_is_local(
        &self,
        collection_id: &str,
    ) -> crate::error::Result<bool> {
        match self.collection_policy.get() {
            Some(policy) => policy.is_local_collection(collection_id).await,
            None => Ok(false),
        }
    }

    pub(crate) async fn collection_version_is_local(
        &self,
        version_id: &str,
    ) -> crate::error::Result<bool> {
        match self.collection_policy.get() {
            Some(policy) => policy.is_local_collection_version(version_id).await,
            None => Ok(false),
        }
    }

    pub(crate) async fn block_is_local_collection(
        &self,
        data: &[u8],
    ) -> crate::error::Result<bool> {
        let Ok(block) = Block::from_dag_cbor(data) else {
            return Ok(false);
        };
        if matches!(
            &block.delta,
            CrdtDelta::CollectionDefinition(payload) if payload.is_local
        ) {
            return Ok(true);
        }
        if let Some(version_id) = block.delta.collection_version_id() {
            if self.collection_version_is_local(version_id).await? {
                return Ok(true);
            }
        }
        if matches!(&block.delta, CrdtDelta::CollectionDefinition(_)) {
            if let Some(heads) = &block.heads {
                for head in heads {
                    if self.collection_version_is_local(&head.to_string()).await? {
                        return Ok(true);
                    }
                }
            }
        }
        Ok(false)
    }
}

/// Why a push is refused for good as it arrives, judged on its head alone
/// before the arrival gate. Counted here; nothing stored or fetched.
pub(super) async fn arrival_refusal(
    manager: &SyncManager,
    message: &PushLogBroadcast,
) -> Option<Error> {
    let gate = manager.receive_gate.get()?;
    let head = Cid::try_from(message.cid.as_ref()).ok()?;
    verify_block_cid(&head, &message.block).ok()?;
    let refusal = gate
        .refusal(&message.collection_id, &message.doc_id, &message.block)
        .await?;
    match refusal {
        ArrivalRefusal::UnsignedUnderPolicy => {
            manager.diagnostics().record_unsigned_document_refused();
            tracing::debug!(
                head = %head,
                doc_id = %message.doc_id,
                collection_id = %message.collection_id,
                "Pushed unsigned document of a collection under a policy refused"
            );
            Some(Error::UnsignedDocumentRefused {
                collection_id: message.collection_id.clone(),
                doc_id: message.doc_id.clone(),
            })
        }
        // A view refusal answers a view push, never a document's: the merge
        // judges a document a gate refused with one.
        ArrivalRefusal::ViewNotSyncable
        | ArrivalRefusal::ViewMaintainedHere
        | ArrivalRefusal::ViewDefinitionNotServed
        | ArrivalRefusal::ViewBlockInvalid => None,
    }
}

/// The arrival check on a push, on its head and this node's store. `false`
/// when the gate refused it: nothing stored and nothing fetched. A head whose
/// bytes do not match its CID goes on so the ingest refuses it as before.
pub(super) async fn gate_arrival(
    manager: &SyncManager,
    message: &PushLogBroadcast,
) -> crate::error::Result<bool> {
    if manager.collection_is_local(&message.collection_id).await?
        || manager.block_is_local_collection(&message.block).await?
    {
        tracing::debug!(
            doc_id = %message.doc_id,
            collection_id = %message.collection_id,
            "Rejected local-only collection push before storage"
        );
        manager.diagnostics().record_receive_gate_refusal();
        return Ok(false);
    }
    let Some(gate) = manager.receive_gate.get() else {
        return Ok(true);
    };
    let Ok(head) = Cid::try_from(message.cid.as_ref()) else {
        return Ok(true);
    };
    if verify_block_cid(&head, &message.block).is_err() {
        return Ok(true);
    }
    let stored = StoredBlocks(manager.blockstore().inner().as_ref());
    if gate
        .allows(
            &message.collection_id,
            &message.doc_id,
            &message.block,
            &stored,
        )
        .await?
    {
        return Ok(true);
    }
    tracing::debug!(
        head = %head,
        doc_id = %message.doc_id,
        collection_id = %message.collection_id,
        "Pushed document refused before anything was fetched"
    );
    manager.diagnostics().record_receive_gate_refusal();
    Ok(false)
}

impl SyncCoordinator {
    /// Check every pushed document with `gate` before its blocks are fetched
    /// or stored. The merge keeps its own check as the backstop.
    pub fn set_receive_gate(&self, gate: SharedReceiveGate) {
        let _ = self.manager.receive_gate.set(gate);
    }

    /// Why a push is refused for good as it arrives, judged on its head
    /// alone before `gate_arrival`. A refusal is counted here; nothing of
    /// the push is stored or fetched, and a direct push is answered with it.
    /// A head whose bytes do not match its CID is not judged, so the ingest
    /// refuses it as before.
    pub(super) async fn arrival_refusal(&self, message: &PushLogBroadcast) -> Option<Error> {
        arrival_refusal(&self.manager, message).await
    }

    /// The check on a push as it arrives, on its head and this node's
    /// store. `false` when the gate refused it: nothing of it is stored and
    /// nothing fetched. A head whose bytes do not match its CID goes on, so
    /// the ingest refuses it as before.
    pub(super) async fn gate_arrival(
        &self,
        message: &PushLogBroadcast,
    ) -> crate::error::Result<bool> {
        gate_arrival(&self.manager, message).await
    }

    /// The check on a CAR fetched for `root`, before its blocks are
    /// imported. `false` when the gate refused the document: the root is
    /// discharged as a terminal skip, as the merge discharges a refusal, so
    /// it is not fetched again.
    pub(super) async fn gate_fetched(
        &self,
        root: &Cid,
        blocks: &mut Vec<(Cid, Vec<u8>)>,
    ) -> crate::error::Result<bool> {
        let mut local = RapidHashSet::new();
        for (index, (cid, data)) in blocks.iter().enumerate() {
            if self.manager.block_is_local_collection(data).await? {
                local.insert(*cid);
            }
            if (index + 1) % CAR_CHECK_PAGE == 0 {
                crate::rt::yield_now().await;
            }
        }
        if !local.is_empty() {
            let stored_root = if blocks.iter().any(|(cid, _)| cid == root) {
                None
            } else {
                self.manager
                    .blockstore()
                    .get(root)
                    .await
                    .map_err(Error::from_blockstore)?
            };
            if car_root_reaches_local(root, blocks, stored_root.as_deref(), &local).await {
                tracing::debug!(root = %root, "Rejected fetched CAR whose root reaches a local-only collection block");
                return self.discharge_refused_fetch(root).await;
            }
            blocks.retain(|(cid, _)| !local.contains(cid));
        }
        let pending = self.manager.pending_dag_snapshot(root);
        if let Some(pending) = &pending {
            if self.collection_is_local(&pending.collection_id).await? {
                return self.discharge_refused_fetch(root).await;
            }
        }
        let Some(gate) = self.manager.receive_gate.get() else {
            return Ok(true);
        };
        let Some(pending) = pending else {
            return Ok(true);
        };
        let stored = StoredBlocks(self.manager.blockstore().inner().as_ref());
        let car = CarBlocks::new(
            blocks
                .iter()
                .map(|(cid, data)| (*cid, Bytes::copy_from_slice(data))),
            Some(&stored),
        );
        let Some(head) = car.block(root).await else {
            return Ok(true);
        };
        match gate
            .allows(&pending.collection_id, &pending.doc_id, &head, &car)
            .await
        {
            Ok(true) => return Ok(true),
            Ok(false) => {}
            Err(error) => {
                tracing::warn!(
                    root = %root,
                    doc_id = %pending.doc_id,
                    collection_id = %pending.collection_id,
                    %error,
                    "Receive gate could not decide; the block-sync owner records the failure"
                );
                return Err(error);
            }
        }
        tracing::debug!(
            root = %root,
            doc_id = %pending.doc_id,
            collection_id = %pending.collection_id,
            "Fetched document refused before its CAR was imported"
        );
        self.discharge_refused_fetch(root).await
    }

    /// Discharge a fetched CAR refused for good, then count it. If the root
    /// cannot be settled, report the gate unavailable so the fetch stays
    /// retryable instead of being reported as a successful ingest.
    async fn discharge_refused_fetch(&self, root: &Cid) -> crate::error::Result<bool> {
        if let Err(error) = self.manager.mark_as_merged(root).await {
            tracing::warn!(root = %root, %error, "Could not discharge a refused root");
            return Err(crate::error::Error::ReceiveGateUnavailable(
                error.to_string(),
            ));
        }
        self.manager.diagnostics.record_receive_gate_refusal();
        Ok(false)
    }
}

/// An unrelated CAR member cannot decide the requested root's admission.
async fn car_root_reaches_local(
    root: &Cid,
    blocks: &[(Cid, Vec<u8>)],
    stored_root: Option<&[u8]>,
    local: &RapidHashSet<Cid>,
) -> bool {
    let mut by_cid: RapidHashMap<_, _> = blocks
        .iter()
        .map(|(cid, data)| (*cid, data.as_slice()))
        .collect();
    if let Some(data) = stored_root {
        by_cid.entry(*root).or_insert(data);
    }
    let mut pending = vec![*root];
    let mut visited = RapidHashSet::new();
    visited.insert(*root);
    let mut checked = 0;
    while let Some(cid) = pending.pop() {
        checked += 1;
        if checked == CAR_CHECK_PAGE {
            crate::rt::yield_now().await;
            checked = 0;
        }
        if local.contains(&cid) {
            return true;
        }
        let Some(data) = by_cid.get(&cid) else {
            continue;
        };
        let Ok(block) = Block::from_dag_cbor(data) else {
            continue;
        };
        for (index, child) in block
            .heads
            .into_iter()
            .flatten()
            .chain(block.links.into_iter().flatten().map(|link| link.link))
            .chain(block.encryption)
            .chain(block.signature)
            .enumerate()
        {
            if by_cid.contains_key(&child) && visited.insert(child) {
                pending.push(child);
            }
            if (index + 1) % CAR_CHECK_PAGE == 0 {
                crate::rt::yield_now().await;
            }
        }
    }
    false
}
