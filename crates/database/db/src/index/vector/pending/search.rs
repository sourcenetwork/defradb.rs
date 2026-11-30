//! Merging graph hits with a deferred index's pending writes.

use rapidhash::{HashSetExt, RapidHashSet};

use super::entry::{PendingEntry, PendingOp};
use crate::index::error::Result;
use crate::index::vector::engine::ann::{Admit, Neighbor, VectorIndexEngine};
use defra_core::vector::{Element, Metric};

pub(crate) async fn merge_pending<E, Q, A>(
    engine: &E,
    pending: &[PendingEntry],
    metric: Metric,
    query: &[Q],
    k: usize,
    effort: Option<usize>,
    admit: &A,
) -> Result<Vec<Neighbor>>
where
    E: VectorIndexEngine,
    Q: Element,
    A: Admit,
{
    let mut hits = engine.search_where(query, k, effort, admit).await?;
    if pending.is_empty() || k == 0 {
        return Ok(hits);
    }
    let mut stale = RapidHashSet::with_capacity(pending.len());
    stale.extend(pending.iter().map(|entry| entry.id));
    let widest = k.saturating_add(pending.len());
    let mut asked = k;
    let mut merged = loop {
        let kept: Vec<Neighbor> = hits
            .iter()
            .filter(|hit| !stale.contains(&hit.id))
            .copied()
            .collect();
        if kept.len() >= k || hits.len() < asked || asked >= widest {
            break kept;
        }
        asked = (asked + (k - kept.len())).min(widest);
        hits = engine.search_where(query, asked, effort, admit).await?;
    };

    let query = metric.prepare(query);
    merged.extend(
        pending
            .iter()
            .filter(|entry| entry.op == PendingOp::Upsert && admit.admits(entry.id))
            .map(|entry| Neighbor {
                id: entry.id,
                distance: metric.distance_stored(&query, &entry.vector),
            }),
    );
    merged.sort_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.id.cmp(&b.id))
    });
    merged.truncate(k);
    Ok(merged)
}
