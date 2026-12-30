//! Which view a request reads in no particular order.

use std::sync::Arc;

use lens::{SharedState, TransformId, TransformStore};
use rapidhash::RapidHashMap;
use schema::{CollectionVersion, QuerySource, ViewStorage};

use super::QueryRunner;
use crate::view_shape::{QueryScope, QueryShape};

impl QueryRunner {
    /// `name`, when it is an `OnDemand` view whose query is not All scope and
    /// whose lens is Single: a query of it then reads its top-level documents
    /// in no particular order, since each output depends on one of them, with
    /// its related documents (`ViewOutputOrder.single_any_order`). A build
    /// runs its view as `OnDemand` too, and one that stores its rows in the
    /// order they come says so ([`QueryRunner::with_ordered_view`]). A view
    /// that `name` reads is never named here, and keeps its order.
    pub(super) async fn unordered_view(
        &self,
        name: &str,
        collections: &RapidHashMap<String, Arc<CollectionVersion>>,
    ) -> Option<String> {
        if self.ordered_view {
            return None;
        }
        let view = collections.get(name)?;
        let source = view.query.as_ref()?;
        let unordered = view.view_storage == ViewStorage::OnDemand
            && QueryShape::of(&source.query).is_ok_and(|shape| shape.scope() != QueryScope::All)
            && lens_is_single(source, self.lens_store.as_deref()).await;
        unordered.then(|| name.to_string())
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
