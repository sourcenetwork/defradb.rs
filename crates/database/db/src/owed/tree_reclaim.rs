//! The reclaim of prolly tree nodes no live root names, a page a minute
//! (`defra.prolly.reclaim.schedule`).

use std::sync::Arc;

use storage::stores::prolly_nodes::{reclaim_every, NODES_PER_SWEEP, RECLAIM_PERIOD};

impl crate::database::DB {
    /// Reclaims tree nodes on the database's pool until aborted, holding the
    /// store and not the database. Every node runs it: without it the trees
    /// a view's refreshes replaced stay stored
    /// (`defra.view.gc.replaced_output`).
    pub fn start_tree_reclaim(&self) -> crate::Background {
        let store = Arc::clone(self.store());
        workers::spawn_background(self.pool(), "prolly::reclaim", move || async move {
            let _ = reclaim_every(store, RECLAIM_PERIOD, NODES_PER_SWEEP).await;
        })
        .into()
    }
}
