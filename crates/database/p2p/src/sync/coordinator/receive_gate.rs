//! The receive-path checks on pushed documents: when a push arrives, before
//! its head is stored or anything fetched, a refusal its sender is answered
//! with and then the silent skip; and one on a fetched CAR, before its
//! blocks are imported. `proofs/tla/ReceiveGate.tla` models them.

use async_trait::async_trait;
use blockstore::{verify_replication_block_cid, Blockstore};
use bytes::Bytes;
use cid::Cid;

use super::SyncCoordinator;
use crate::error::Error;
use crate::message::PushLogBroadcast;
use crate::sync::manager::SyncManager;
use crate::sync::receive_gate::{ArrivalRefusal, CarBlocks, GateBlocks, SharedReceiveGate};

/// Blocks this node already stores.
struct StoredBlocks<'a>(&'a dyn Blockstore);

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl GateBlocks for StoredBlocks<'_> {
    async fn block(&self, cid: &Cid) -> Option<Bytes> {
        self.0.get(cid).await.ok().flatten()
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
    verify_replication_block_cid(&head, &message.block).ok()?;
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
pub(super) async fn gate_arrival(manager: &SyncManager, message: &PushLogBroadcast) -> bool {
    let Some(gate) = manager.receive_gate.get() else {
        return true;
    };
    let Ok(head) = Cid::try_from(message.cid.as_ref()) else {
        return true;
    };
    if verify_replication_block_cid(&head, &message.block).is_err() {
        return true;
    }
    let stored = StoredBlocks(manager.blockstore().inner().as_ref());
    if gate
        .allows(
            &message.collection_id,
            &message.doc_id,
            &message.block,
            &stored,
        )
        .await
    {
        return true;
    }
    tracing::debug!(
        head = %head,
        doc_id = %message.doc_id,
        collection_id = %message.collection_id,
        "Pushed document refused before anything was fetched"
    );
    manager.diagnostics().record_receive_gate_refusal();
    false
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
    pub(super) async fn gate_arrival(&self, message: &PushLogBroadcast) -> bool {
        gate_arrival(&self.manager, message).await
    }

    /// The check on a CAR fetched for `root`, before its blocks are
    /// imported. `false` when the gate refused the document: the root is
    /// discharged as a terminal skip, as the merge discharges a refusal, so
    /// it is not fetched again.
    pub(super) async fn gate_fetched(&self, root: &Cid, blocks: &[(Cid, Vec<u8>)]) -> bool {
        let Some(gate) = self.manager.receive_gate.get() else {
            return true;
        };
        let Some(pending) = self.manager.pending_dag_snapshot(root) else {
            return true;
        };
        let stored = StoredBlocks(self.manager.blockstore().inner().as_ref());
        let car = CarBlocks::new(
            blocks
                .iter()
                .map(|(cid, data)| (*cid, Bytes::copy_from_slice(data))),
            Some(&stored),
        );
        let Some(head) = car.block(root).await else {
            return true;
        };
        if gate
            .allows(&pending.collection_id, &pending.doc_id, &head, &car)
            .await
        {
            return true;
        }
        tracing::debug!(
            root = %root,
            doc_id = %pending.doc_id,
            collection_id = %pending.collection_id,
            "Fetched document refused before its CAR was imported"
        );
        match self.manager.mark_as_merged(root).await {
            // Counted last, so a client that sees the count sees the refusal
            // settled: nothing of the CAR imported and the root discharged.
            Ok(()) => self.manager.diagnostics.record_receive_gate_refusal(),
            // The root stays pending and may be fetched again: not settled.
            Err(error) => {
                tracing::warn!(root = %root, %error, "Could not discharge a refused root")
            }
        }
        false
    }
}
