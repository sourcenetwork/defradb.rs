//! A check on pushed documents in the receive path, before their blocks are
//! fetched or stored. The sync layer knows nothing of collections, so the
//! node installs a gate the database implements (its replication filter);
//! the merge keeps its own check as the backstop.
//! `proofs/tla/ReceiveGate.tla` models where the checks run.

use std::sync::Arc;

use async_trait::async_trait;
use bytes::Bytes;
use cid::Cid;
use defra_core::merge::MergeOutcome;
use rapidhash::RapidHashMap;

use crate::error::Result;

/// Where the gate reads the blocks a head links.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait GateBlocks: defra_core::thread_bounds::MaybeSendSync {
    /// The block `cid`, if it is at hand, its bytes already checked against
    /// the CID.
    async fn block(&self, cid: &Cid) -> Option<Bytes>;
}

/// Decides whether a pushed document goes on.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ReceiveGate: defra_core::thread_bounds::MaybeSendSync {
    /// Whether the document `doc_id` of the collection `collection_id`,
    /// whose head is `head`, goes on. A value the gate cannot read lets the
    /// document go on: the next check, or the merge, judges it. An error
    /// means the gate could not decide, so nothing must be stored and a push
    /// must remain retryable.
    async fn allows(
        &self,
        collection_id: &str,
        doc_id: &str,
        head: &[u8],
        blocks: &dyn GateBlocks,
    ) -> Result<bool>;

    /// Why the pushed head `head` of the document `doc_id` is refused for
    /// good, whatever its other blocks hold. Its sender is answered with the
    /// refusal. A head the gate cannot read is not refused here: the merge
    /// judges it.
    async fn refusal(
        &self,
        _collection_id: &str,
        _doc_id: &str,
        _head: &[u8],
    ) -> Option<ArrivalRefusal> {
        None
    }
}

/// Why a pushed head, or a pushed view version, is refused for good when it
/// arrives. The view refusals are named as `defra.view.sync.push.refusal`
/// names them, which is also the `reason` label of the sender's counter
/// `defradb.view.push.refused`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArrivalRefusal {
    /// An unsigned document of a collection under a policy, on a node in
    /// Vera mode.
    UnsignedUnderPolicy,
    /// The view is not eligible for sync on the receiver.
    ViewNotSyncable,
    /// The receiver maintains the view, and takes no other node's versions
    /// of it yet.
    ViewMaintainedHere,
    /// The receiver holds no definition of the view, or does not serve or
    /// build the pushed one.
    ViewDefinitionNotServed,
    /// The version's header, or an item the push carries, is invalid.
    ViewBlockInvalid,
}

impl ArrivalRefusal {
    /// Every refusal.
    const ALL: [Self; 5] = [
        Self::UnsignedUnderPolicy,
        Self::ViewNotSyncable,
        Self::ViewMaintainedHere,
        Self::ViewDefinitionNotServed,
        Self::ViewBlockInvalid,
    ];

    /// The words the sender is answered with.
    pub fn message(self) -> &'static str {
        match self {
            Self::UnsignedUnderPolicy => MergeOutcome::UNSIGNED_UNDER_POLICY,
            Self::ViewNotSyncable => "ViewNotSyncable",
            Self::ViewMaintainedHere => "ViewMaintainedHere",
            Self::ViewDefinitionNotServed => "ViewDefinitionNotServed",
            Self::ViewBlockInvalid => "ViewBlockInvalid",
        }
    }

    /// The refusal a reply's error text names, if it names one.
    pub fn from_reply(message: &str) -> Option<Self> {
        Self::ALL
            .into_iter()
            .find(|refusal| refusal.message() == message)
    }
}

/// Blocks held in memory, as a CAR carries them, in front of another
/// source.
pub struct CarBlocks<'a> {
    blocks: RapidHashMap<Cid, Bytes>,
    behind: Option<&'a dyn GateBlocks>,
}

impl<'a> CarBlocks<'a> {
    /// `blocks`, then whatever `behind` holds.
    pub fn new<I>(blocks: I, behind: Option<&'a dyn GateBlocks>) -> Self
    where
        I: IntoIterator<Item = (Cid, Bytes)>,
    {
        Self {
            blocks: blocks.into_iter().collect(),
            behind,
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl GateBlocks for CarBlocks<'_> {
    async fn block(&self, cid: &Cid) -> Option<Bytes> {
        match self.blocks.get(cid) {
            Some(block) => Some(block.clone()),
            None => match self.behind {
                Some(behind) => behind.block(cid).await,
                None => None,
            },
        }
    }
}

/// The gate a node runs, if any.
pub type SharedReceiveGate = Arc<dyn ReceiveGate>;
