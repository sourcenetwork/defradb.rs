use std::sync::Arc;

use cid::Cid;
use defra_core::view_block::{GroupHeader, ViewItem};
use regolith::sync::SegQueue;
use storage::corekv::IterOptions;
use storage::keys::view::ViewPositionKey;

use crate::hostile::stalling_peer::StallingPeer;
use crate::hostile::view_peer::{
    CrowdedPeer, ForgingPeer, HoldingPeer, JunkPeer, OpenPull, Served,
};
use crate::scenario::Failure;
use crate::test_case::State;

/// The peers a test keeps connected while they take part in a view's sync,
/// one of each kind, dropped with the test's state.
#[derive(Clone)]
pub struct KeptViewPeers {
    pub(super) forging: Arc<SegQueue<ForgingPeer>>,
    pub(super) holding: Arc<SegQueue<HoldingPeer>>,
    pub(super) pulling: Arc<SegQueue<OpenPull>>,
    pub(super) stalling: Arc<SegQueue<StallingPeer>>,
    pub(super) junk: Arc<SegQueue<JunkPeer>>,
    pub(super) crowded: Arc<SegQueue<CrowdedPeer>>,
}

impl Default for KeptViewPeers {
    fn default() -> Self {
        Self {
            forging: Arc::new(SegQueue::new()),
            holding: Arc::new(SegQueue::new()),
            pulling: Arc::new(SegQueue::new()),
            stalling: Arc::new(SegQueue::new()),
            junk: Arc::new(SegQueue::new()),
            crowded: Arc::new(SegQueue::new()),
        }
    }
}

/// The one peer `kept` holds.
pub(super) fn take<T>(kept: &SegQueue<T>, what: &str) -> crate::Result<T> {
    kept.pop()
        .ok_or_else(|| Failure::operation(format!("the test keeps no {what}")))
}

/// The collection ID of `view` on `node`.
pub(super) fn collection_id(state: &State, node: &str, view: &str) -> crate::Result<String> {
    let core = core(state, node)?;
    let collection = core
        .database()
        .get_collection(view)
        .map_err(|e| Failure::operation(e.to_string()))?
        .ok_or_else(|| Failure::operation(format!("no view {view}")))?;
    Ok(collection.schema().collection_id.clone())
}

pub(crate) fn core(state: &State, node: &str) -> crate::Result<Arc<defra_node::Node>> {
    state
        .node(node)?
        .core()
        .ok_or_else(|| Failure::unsupported("a view peer beside a node in another process"))
}

/// The items `node` serves for `view`, each with its header, read from the
/// node's own store.
pub(super) fn served(state: &State, node: &str, view: &str) -> crate::Result<Vec<Served>> {
    let core = core(state, node)?;
    let database = core.database();
    let view = database
        .get_collection(view)
        .map_err(|e| Failure::operation(e.to_string()))?
        .ok_or_else(|| Failure::operation(format!("no view {view}")))?
        .schema()
        .root_id;
    Ok(state.block_on(async {
        let txn = database.new_txn(true).await.unwrap();
        let headstore = txn.headstore().unwrap();
        let record = views::generation::read_record(&headstore, view)
            .await
            .unwrap();
        let serving = record.serving.expect("the view serves a generation");
        let prefix = ViewPositionKey::generation_prefix(view, serving.id);
        let blockstore = txn.blockstore().unwrap();
        let mut iter = txn
            .datastore()
            .unwrap()
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .unwrap();
        let mut items = Vec::new();
        while let Some(pair) = iter.next().await.unwrap() {
            let key = ViewPositionKey::parse(&pair.key).expect("a position key");
            let item_cid = Cid::try_from(pair.value.as_ref()).unwrap();
            let bytes = blockstore.get(&item_cid.to_bytes()).await.unwrap().unwrap();
            let item = ViewItem::decode(&bytes).unwrap();
            let bytes = blockstore
                .get(&item.group.to_bytes())
                .await
                .unwrap()
                .unwrap();
            items.push(Served {
                definition: item.view,
                grouping_id: key.grouping_id,
                index: key.output_index,
                item_cid,
                header: GroupHeader::decode(&bytes).unwrap(),
                item,
            });
        }
        iter.close().await.unwrap();
        let _ = txn.discard();
        items
    }))
}
