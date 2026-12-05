//! One page of owed work: planned on a snapshot, prepared outside any
//! transaction, applied in one (`proofs/tla/OwedPage.tla`).

use std::sync::Arc;

use storage::corekv::Store;

use super::{Kind, Page, Planned, Target, Worked};
use crate::database::DB;

/// Does one page of `target`'s work, or `None` when nothing is owed.
pub(crate) async fn run_page<K, S>(
    db: &DB<S>,
    kind: &Arc<K>,
    label: &str,
    target: Target,
    page: &Page,
) -> Result<Option<Worked<K::Error>>, K::Error>
where
    K: Kind<S>,
    S: Store + 'static,
{
    let plan = match kind.plan(db, label, target, page).await? {
        Planned::Nothing => return Ok(None),
        Planned::Done(worked) => return Ok(Some(worked)),
        Planned::Apply(plan) => plan,
    };
    let plan = Arc::new(kind.prepare(db, plan).await?);
    let kind = Arc::clone(kind);
    datastore::transact(
        db.store().as_ref(),
        db.options().retry_options(),
        move |txn| {
            let (kind, plan) = (Arc::clone(&kind), Arc::clone(&plan));
            Box::pin(async move {
                kind.apply(txn, &plan)
                    .await
                    .map_err(datastore::Error::Abort)
            })
        },
    )
    .await
    .map(Some)
    .map_err(|error| error.into_abort().unwrap_or_else(K::Error::from))
}
