//! Where a document's heads are offered again to the replicators of its
//! collection, pushed as a new head is, so that `share` decides each push
//! afresh (`defra.acp.exchange.reoffer`).

use std::sync::{Arc, Weak};

use async_trait::async_trait;
use blockstore::Blockstore;
use bytes::Bytes;
use cid::Cid;
use defra_core::thread_bounds::MaybeSendSync;
use p2p::sync::SyncCoordinator;
use p2p::transport::P2PTransport;

/// One head of a document, offered again.
pub struct OfferedHead {
    pub cid: Cid,
    pub block: Bytes,
    pub doc_id: String,
    pub collection_id: String,
    /// The creator the push names; the node's own peer when `None`.
    pub creator: Option<String>,
}

/// Pushes heads to the replicators of their collection.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait HeadOffer: MaybeSendSync {
    /// Push `head` to every replicator of its collection; done once each
    /// replicator's marker for it is durable.
    async fn offer(&self, head: OfferedHead) -> p2p::error::Result<()>;
}

/// [`HeadOffer`] through the node's `SyncCoordinator`, held weakly: the
/// database holds this, and the coordinator holds the database.
pub struct SyncHeadOffer<B, T>
where
    B: Blockstore + MaybeSendSync + 'static,
    T: P2PTransport + 'static,
{
    sync: Weak<SyncCoordinator<B, T>>,
}

impl<B, T> SyncHeadOffer<B, T>
where
    B: Blockstore + MaybeSendSync + 'static,
    T: P2PTransport + 'static,
{
    pub fn new(sync: &Arc<SyncCoordinator<B, T>>) -> Self {
        Self {
            sync: Arc::downgrade(sync),
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<B, T> HeadOffer for SyncHeadOffer<B, T>
where
    B: Blockstore + MaybeSendSync + 'static,
    T: P2PTransport + 'static,
{
    async fn offer(&self, head: OfferedHead) -> p2p::error::Result<()> {
        let Some(sync) = self.sync.upgrade() else {
            return Err(p2p::error::Error::DurableHeadMarker(
                "P2P has stopped".to_owned(),
            ));
        };
        sync.push_to_replicators_with_creator(
            &head.cid,
            &head.block,
            &head.doc_id,
            &head.collection_id,
            head.creator.as_deref(),
        )
        .await
    }
}
