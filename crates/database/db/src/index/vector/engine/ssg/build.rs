//! Building the pruned graph from HNSW's layer 0.

use rapidhash::{HashSetExt, RapidHashSet};

use super::codec::{self, BuiltState};
use super::Ssg;
use crate::index::error::{Error, Result};
use crate::index::vector::engine::ann::Candidate;
use crate::index::vector::engine::ivf::pq::TRAIN_PER_LIST;
use crate::index::vector::engine::select::Angular;
use crate::index::vector::engine::select::EdgeSelector;
use crate::index::vector::store::{NodeId, VectorNodeStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SsgBuildReport {
    pub nodes: u64,
    pub edges: u64,
    /// Nodes the connectivity pass had to attach, which the pruning had left
    /// unreachable from the entry point.
    pub reattached: u64,
    pub state: BuiltState,
}

impl<S> Ssg<S>
where
    S: VectorNodeStore,
{
    /// Vectors held, tombstones excluded.
    pub async fn live_count(&self) -> Result<u64> {
        let mut count = 0u64;
        self.store()
            .iterate_nodes(&mut |_| {
                count += 1;
                Ok(())
            })
            .await?;
        Ok(count)
    }

    /// Whether at least `wanted` live vectors are stored, counting no further.
    ///
    /// The count is bounded by what the question needs rather than by the
    /// corpus, so asking it on every write costs a constant rather than a scan.
    /// See [`IvfPq::live_count_at_least`](super::super::ivf::pq::IvfPq::live_count_at_least)
    /// for why returning an error from the visitor is what stops the walk early.
    pub async fn live_count_at_least(&self, wanted: u64) -> Result<bool> {
        if wanted == 0 {
            return Ok(true);
        }
        let mut count = 0u64;
        match self
            .store()
            .iterate_nodes(&mut |_| {
                count += 1;
                if count < wanted {
                    Ok(())
                } else {
                    Err(Error::Other(
                        "vector index: live_count_at_least stopped early".into(),
                    ))
                }
            })
            .await
        {
            Ok(()) => Ok(false),
            Err(_) if count >= wanted => Ok(true),
            Err(err) => Err(err),
        }
    }

    /// Whether there are enough nodes for a build to be worth it.
    ///
    /// SSG's own parameters (`r`, `angle`, `pool`) are all fixed by
    /// configuration and none scale with the corpus, so unlike IVF-PQ's
    /// `nlist` none of them implies a threshold on their own. This borrows
    /// IVF-PQ's rule instead, substituting `r` for `nlist`: both are the
    /// structural fan-out a build commits to (coarse lists there, edges per
    /// node here), so the same `TRAIN_PER_LIST` per-unit minimum applies,
    /// giving `r * TRAIN_PER_LIST` live nodes before a build pays for itself.
    pub async fn should_build(&self) -> Result<bool> {
        if self.is_built().await? {
            return Ok(false);
        }
        let wanted = u64::from(self.params().r) * u64::from(TRAIN_PER_LIST);
        self.live_count_at_least(wanted).await
    }

    /// Prunes every node's layer-0 neighbours by angle, then repairs
    /// connectivity so no node is stranded.
    ///
    /// One node's neighbour list is resident at a time; the visited set is `N`
    /// bits, which is the only term that grows with the corpus.
    pub async fn build(&mut self) -> Result<SsgBuildReport> {
        let Some(meta) = self.store().get_meta().await? else {
            return Err(Error::Other(
                "vector index: nothing to build an SSG graph from".into(),
            ));
        };

        let selector = Angular::new(self.params().angle as f32);
        let max = self.params().r as usize;
        let metric = self.metric();

        let mut ids = Vec::new();
        self.store()
            .iterate_nodes(&mut |node| {
                ids.push(node.id);
                Ok(())
            })
            .await?;
        if ids.is_empty() {
            return Err(Error::Other(
                "vector index: nothing to build an SSG graph from".into(),
            ));
        }

        let mut edges = 0u64;
        for id in &ids {
            let Some(node) = self.store().get_node(*id).await? else {
                continue;
            };
            let mut candidates = Vec::new();
            for neighbour in node.neighbors(0) {
                if let Some(other) = self.store().get_node(*neighbour).await? {
                    if other.deleted {
                        continue;
                    }
                    candidates.push(Candidate {
                        id: other.id,
                        distance: metric.distance_stored(&node.vector, &other.vector),
                        vector: other.vector.into(),
                    });
                }
            }

            let kept: Vec<NodeId> = selector
                .select(metric, &node.vector, &candidates, max)
                .into_iter()
                .map(|c| c.id)
                .collect();
            edges += kept.len() as u64;
            self.store_mut()
                .put_aux(
                    codec::ADJACENCY,
                    &codec::node_key(*id),
                    &codec::encode_neighbours(&kept),
                )
                .await?;
        }

        let reattached = self
            .repair_connectivity(meta.entry_point, &ids, max)
            .await?;

        let state = BuiltState {
            entry_point: meta.entry_point,
            nodes: ids.len() as u64,
        };
        self.store_mut()
            .put_aux(codec::STATE, b"", &codec::encode_state(&state))
            .await?;

        Ok(SsgBuildReport {
            nodes: ids.len() as u64,
            edges,
            reattached,
            state,
        })
    }

    /// Attaches a node written after the build.
    ///
    /// Without this the node reaches the HNSW graph but never the pruned one a
    /// search walks, so it is invisible until the next rebuild.
    pub(super) async fn attach(&mut self, id: NodeId) -> Result<()> {
        // Updating a vector must not remove paths through this node.
        if self
            .store()
            .get_aux(codec::ADJACENCY, &codec::node_key(id))
            .await?
            .is_some()
        {
            return Ok(());
        }
        let Some(node) = self.store().get_node(id).await? else {
            return Ok(());
        };
        let metric = self.metric();
        let max = self.params().r as usize;
        let selector = Angular::new(self.params().angle as f32);

        let mut candidates = Vec::new();
        for neighbour in node.neighbors(0) {
            if let Some(other) = self.store().get_node(*neighbour).await? {
                if other.deleted || other.id == id {
                    continue;
                }
                candidates.push(Candidate {
                    id: other.id,
                    distance: metric.distance_stored(&node.vector, &other.vector),
                    vector: other.vector.into(),
                });
            }
        }

        let kept: Vec<NodeId> = selector
            .select(metric, &node.vector, &candidates, max)
            .into_iter()
            .map(|c| c.id)
            .collect();
        self.store_mut()
            .put_aux(
                codec::ADJACENCY,
                &codec::node_key(id),
                &codec::encode_neighbours(&kept),
            )
            .await?;

        let state = self.built().await?.expect("attach requires a built graph");
        let host = self
            .nearest_reachable(&node.vector, state.entry_point)
            .await?;
        self.connect(host, id, max).await?;
        Ok(())
    }

    /// Splice an unreachable node into a reachable edge instead of deleting
    /// that edge's only path. The new node inherits the displaced destination.
    async fn connect(&mut self, host: NodeId, id: NodeId, max: usize) -> Result<()> {
        let mut hosts = self.neighbours(host).await?;
        if host == id || hosts.contains(&id) {
            return Ok(());
        }
        if hosts.len() >= max {
            let node = self
                .store()
                .get_node(host)
                .await?
                .ok_or_else(|| Error::Other("SSG host is missing".into()))?;
            let mut worst = 0;
            let mut distance = f64::NEG_INFINITY;
            for (slot, neighbor) in hosts.iter().enumerate() {
                let score = match self.store().get_node(*neighbor).await? {
                    Some(other) => self.metric().distance_stored(&node.vector, &other.vector),
                    None => f64::INFINITY,
                };
                if score >= distance {
                    worst = slot;
                    distance = score;
                }
            }
            let displaced = hosts.remove(worst);
            let mut edges = self.neighbours(id).await?;
            if !edges.contains(&displaced) {
                if edges.len() >= max {
                    edges.pop();
                }
                edges.push(displaced);
                self.store_mut()
                    .put_aux(
                        codec::ADJACENCY,
                        &codec::node_key(id),
                        &codec::encode_neighbours(&edges),
                    )
                    .await?;
            }
        }
        hosts.push(id);
        self.store_mut()
            .put_aux(
                codec::ADJACENCY,
                &codec::node_key(host),
                &codec::encode_neighbours(&hosts),
            )
            .await
    }

    /// Angular pruning can strand a node: nothing reachable from the entry
    /// point points at it, so no search can ever return it. Each stranded node
    /// is attached to the nearest node the walk *can* reach.
    async fn repair_connectivity(
        &mut self,
        entry: NodeId,
        ids: &[NodeId],
        max: usize,
    ) -> Result<u64> {
        let mut visited: RapidHashSet<NodeId> = RapidHashSet::with_capacity(ids.len());
        let mut stack = vec![entry];
        while let Some(id) = stack.pop() {
            if !visited.insert(id) {
                continue;
            }
            for neighbour in self.neighbours(id).await? {
                if !visited.contains(&neighbour) {
                    stack.push(neighbour);
                }
            }
        }

        let mut reattached = 0u64;
        for id in ids {
            if visited.contains(id) {
                continue;
            }
            let Some(node) = self.store().get_node(*id).await? else {
                continue;
            };

            // The nearest reachable node, found by walking the graph as a
            // search would, so the repair matches how it will be traversed.
            let host = self.nearest_reachable(&node.vector, entry).await?;
            self.connect(host, *id, max).await?;

            reattached += 1;
            stack.push(*id);
            while let Some(reached) = stack.pop() {
                if visited.insert(reached) {
                    stack.extend(self.neighbours(reached).await?);
                }
            }
        }
        Ok(reattached)
    }

    async fn nearest_reachable(&self, target: &[f32], entry: NodeId) -> Result<NodeId> {
        let metric = self.metric();
        let mut current = entry;
        let mut best = match self.store().get_node(entry).await? {
            Some(node) => metric.distance_stored(target, &node.vector),
            None => return Ok(entry),
        };

        loop {
            let mut moved = false;
            for neighbour in self.neighbours(current).await? {
                let Some(node) = self.store().get_node(neighbour).await? else {
                    continue;
                };
                let distance = metric.distance_stored(target, &node.vector);
                if distance < best {
                    best = distance;
                    current = neighbour;
                    moved = true;
                }
            }
            if !moved {
                return Ok(current);
            }
        }
    }
}
