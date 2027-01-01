//! Which stored views a request reads run live: those that were `OnDemand`
//! and whose first stored output is still being built.

use std::sync::Arc;

use rapidhash::{HashSetExt, RapidHashMap, RapidHashSet};
use schema::CollectionVersion;

use crate::error::Result;
use crate::fetcher::DocFetcher;

/// The stored views a query of `name` runs live, by root ID: `name` itself,
/// and, as a live view reads its source, each view below it that does so too.
/// A view that serves stored output reads no source, so the walk ends there.
pub(crate) async fn live_views<F>(
    fetcher: &F,
    name: &str,
    collections: &RapidHashMap<String, Arc<CollectionVersion>>,
) -> Result<RapidHashSet<u32>>
where
    F: DocFetcher + ?Sized,
{
    let mut live = RapidHashSet::new();
    let mut seen = RapidHashSet::new();
    let mut next = collections.get(name);
    while let Some(view) = next {
        let Some(source) = &view.query else { break };
        if !seen.insert(view.root_id) {
            break;
        }
        if view.view_storage.is_stored() {
            if !fetcher.view_runs_live(view.root_id).await? {
                break;
            }
            live.insert(view.root_id);
        }
        next = source
            .query
            .get("Name")
            .and_then(|name| name.as_str())
            .and_then(|name| collections.get(name));
    }
    Ok(live)
}
