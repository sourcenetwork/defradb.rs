//! A stamp a node writes, published once its transaction commits as a local
//! write is: an update event on the bus, and a push to the node's
//! replicators and the collection's topic.

use std::sync::Arc;

use cid::Cid;
use storage::corekv::OnCommit;

use crate::collection::Collection;
use crate::event::emission::{register_update_event_on, TxnBroadcastEvent, TxnBroadcaster};

/// Where a node publishes what it writes: its bus and its replication.
#[derive(Clone, Default)]
pub(crate) struct Publish {
    pub(crate) bus: Option<Arc<dyn events::Bus>>,
    pub(crate) broadcaster: Option<Arc<dyn TxnBroadcaster>>,
}

impl Publish {
    pub(crate) fn of<S>(db: &crate::database::DB<S>) -> Self
    where
        S: storage::corekv::Store + 'static,
    {
        Self {
            bus: db.event_bus().cloned(),
            broadcaster: db.txn_broadcaster(),
        }
    }
}

/// Register through `on_commit` the publication, to `publish`, of the stamp
/// `cid` of `doc_id` in `collection`, with bytes `block`, written as
/// `creator`.
pub(super) fn stamp_on_commit<F>(
    publish: &Publish,
    on_commit: F,
    collection: &Collection,
    doc_id: &str,
    cid: Cid,
    block: &[u8],
    creator: Option<String>,
) -> crate::Result<()>
where
    F: Fn(OnCommit) -> crate::Result<()>,
{
    register_update_event_on(
        on_commit,
        publish.bus.as_ref(),
        publish.broadcaster.as_ref(),
        None,
        TxnBroadcastEvent {
            collection_name: collection.name().to_owned(),
            collection_id: collection.collection_id().to_owned(),
            doc_id: doc_id.to_owned(),
            doc_cid: cid,
            doc_block: bytes::Bytes::copy_from_slice(block),
            document_json: None,
            collection_block: None,
            creator_did: creator,
            follows: None,
        },
        None,
    )
}
