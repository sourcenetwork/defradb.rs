//! How the views a request reads order their documents.

use std::sync::Arc;

use lens::{SharedState, TransformId, TransformStore};
use rapidhash::RapidHashMap;
use schema::{CollectionVersion, QuerySource, ViewStorage};

use super::QueryRunner;
use crate::planner::ViewOrders;
use crate::view_shape::{QueryScope, QueryShape};

impl QueryRunner {
    /// The orders of the view `name` and of each view below it, each from its
    /// own definition: what reads a view changes nothing about it
    /// (`defra.view.order.view_rows`).
    ///
    /// An `OnDemand` view whose query is not All scope and whose lens is
    /// Single reads its top-level documents in no particular order, since
    /// each output depends on one of them, with its related documents
    /// (`ViewOutputOrder.single_any_order`). A build runs its view as
    /// `OnDemand` too, and one that stores its rows in the order they come
    /// says so ([`QueryRunner::with_ordered_view`]).
    pub(super) async fn view_orders(
        &self,
        name: &str,
        collections: &RapidHashMap<String, Arc<CollectionVersion>>,
    ) -> ViewOrders {
        let mut orders = ViewOrders::default();
        let mut next = collections.get(name);
        while let Some(view) = next {
            let Some(source) = &view.query else { break };
            if !orders.seen.insert(view.name.clone()) {
                break;
            }
            let shape = QueryShape::of(&source.query);
            if shape.is_ok_and(|shape| shape.scope() != QueryScope::All)
                && lens_is_single(source, self.lens_store.as_deref()).await
            {
                orders.per_document.insert(view.name.clone());
                let ordered = self.ordered_view && view.name == name;
                if view.view_storage == ViewStorage::OnDemand && !ordered {
                    orders.unordered.insert(view.name.clone());
                }
            }
            next = source
                .query
                .get("Name")
                .and_then(|name| name.as_str())
                .and_then(|name| collections.get(name));
        }
        orders
    }
}

/// Whether the lens of `source` declares itself Single, or it has none. One
/// whose declaration cannot be read is not: the query that runs it reports
/// why.
async fn lens_is_single(source: &QuerySource, lenses: Option<&dyn TransformStore>) -> bool {
    let Some(transform) = source.transform.as_deref() else {
        return true;
    };
    let Some(lenses) = lenses else {
        return false;
    };
    let id = TransformId::new(transform);
    match lenses.module_scopes(&id).await {
        Ok(modules) => {
            lens::pipeline_scope(&id, &modules).is_ok_and(|scope| scope.net == SharedState::Single)
        }
        Err(_) => false,
    }
}
