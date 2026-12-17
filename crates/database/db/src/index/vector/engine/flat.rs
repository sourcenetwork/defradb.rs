//! Exhaustive scan: the exact answer, linear in the corpus.
//!
//! The oracle a differential test needs: an approximate index cannot be checked
//! against another approximate one. It also keeps [`VectorIndexEngine`] honest,
//! since a trait with one implementor is a guess. Not exposed as a
//! user-selectable kind.

use super::ann::{Admit, EngineKind, Neighbor, VectorIndexEngine};
use crate::index::error::Result;
use crate::index::vector::store::{Node, NodeId, VectorNodeStore};
use defra_core::vector::{Element, Metric};

/// Every live node, scored and ranked.
#[derive(Debug, Clone)]
pub struct Flat<S> {
    store: S,
    metric: Metric,
}

impl<S> Flat<S> {
    pub fn new(store: S, metric: Metric) -> Self {
        Self { store, metric }
    }

    pub fn store(&self) -> &S {
        &self.store
    }

    pub fn store_mut(&mut self) -> &mut S {
        &mut self.store
    }

    pub fn into_store(self) -> S {
        self.store
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait::async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait::async_trait(?Send))]
impl<S> VectorIndexEngine for Flat<S>
where
    S: VectorNodeStore,
{
    fn kind(&self) -> EngineKind {
        EngineKind::Flat
    }

    /// No graph to maintain, so a node is stored with no layers at all.
    async fn insert<E>(&mut self, id: NodeId, vector: &[E]) -> Result<()>
    where
        E: Element,
    {
        let vector = self.metric.prepare(vector);
        self.store
            .put_node(Node {
                id,
                vector,
                layers: Vec::new(),
                deleted: false,
            })
            .await
    }

    async fn delete(&mut self, id: NodeId) -> Result<bool> {
        // The value as stored: a trained node has no vector of its own, and
        // putting it back must not reintroduce one.
        let Some(mut node) = self.store.get_node_stored(id).await? else {
            return Ok(false);
        };
        if node.deleted {
            return Ok(false);
        }
        node.deleted = true;
        self.store.put_node(node).await?;
        Ok(true)
    }

    /// `effort` is ignored: an exhaustive scan has no accuracy to trade. Holds
    /// `k` results rather than scoring the whole corpus and sorting.
    async fn search_where<E, A>(
        &self,
        query: &[E],
        k: usize,
        _effort: Option<usize>,
        admit: &A,
    ) -> Result<Vec<Neighbor>>
    where
        E: Element,
        A: Admit,
    {
        if k == 0 {
            return Ok(Vec::new());
        }
        let query = self.metric.prepare(query);
        Ok(
            scan_nearest(&self.store, self.metric, &query, k, usize::MAX, admit)
                .await?
                .unwrap_or_default(),
        )
    }
}

/// Ranks a complete scan, or returns `None` if the store exceeds the budget.
pub(super) async fn scan_nearest<S, A>(
    store: &S,
    metric: Metric,
    query: &[f32],
    k: usize,
    budget: usize,
    admit: &A,
) -> Result<Option<Vec<Neighbor>>>
where
    S: VectorNodeStore,
    A: Admit,
{
    // The farthest kept candidate is on top, so the heap can discard it
    // without sorting the entire corpus.
    let mut best = std::collections::BinaryHeap::new();
    let exhausted = store
        .scan_nodes_admitted(budget, admit, |node| {
            let candidate = Ranked {
                id: node.id,
                distance: metric.distance_stored(query, &node.vector),
            };
            if best.len() < k {
                best.push(candidate);
            } else if let Some(mut worst) = best.peek_mut() {
                if candidate < *worst {
                    *worst = candidate;
                }
            }
            Ok(())
        })
        .await?;

    Ok(exhausted.then(|| {
        best.into_sorted_vec()
            .into_iter()
            .map(|r| Neighbor {
                id: r.id,
                distance: r.distance,
            })
            .collect()
    }))
}

/// [`scan_nearest`] over the whole store: the exact ranking, however large.
pub(super) async fn search_prepared<S, A>(
    store: &S,
    metric: Metric,
    query: &[f32],
    k: usize,
    admit: &A,
) -> Result<Vec<Neighbor>>
where
    S: VectorNodeStore,
    A: Admit,
{
    Ok(scan_nearest(store, metric, query, k, usize::MAX, admit)
        .await?
        .unwrap_or_default())
}

/// Nearest is least, so the heap's top is the worst kept result.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Ranked {
    id: NodeId,
    distance: f64,
}

impl Eq for Ranked {}

impl Ord for Ranked {
    fn cmp(&self, other: &Self) -> std::cmp::Ordering {
        self.distance
            .total_cmp(&other.distance)
            .then_with(|| self.id.cmp(&other.id))
    }
}

impl PartialOrd for Ranked {
    fn partial_cmp(&self, other: &Self) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}
