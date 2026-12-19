//! Graph construction: INSERT (paper Algorithm 1) and link maintenance.

use super::Hnsw;
use crate::index::error::{Error, Result};
use crate::index::vector::store::{Meta, Node, NodeId, VectorNodeStore};
use defra_core::vector::Element;

impl<S> Hnsw<S>
where
    S: VectorNodeStore,
{
    /// Adds `vector` under `id`, replacing any node already stored there.
    pub async fn insert<E>(&mut self, id: NodeId, vector: &[E]) -> Result<()>
    where
        E: Element,
    {
        let vector = self.prepared(vector);
        self.insert_prepared(id, vector).await
    }

    /// Adds an already-prepared `vector` under `id`.
    pub(crate) async fn insert_prepared(&mut self, id: NodeId, vector: Vec<f32>) -> Result<()> {
        let top_level = self.sampler.level(id.0, self.params.ml);

        let Some(mut meta) = self.store.get_meta_advisory().await? else {
            self.store
                .put_node(Node::new(id, vector, top_level))
                .await?;
            return self
                .store
                .put_meta(Meta {
                    entry_point: id,
                    top_layer: top_level,
                    live: 1,
                    waste: 0,
                    // One, not zero: this graph was created by code that
                    // already refuses self-links, so it is owed no healing
                    // rebuild. Zero is reserved for graphs last written
                    // before that, which the background task rebuilds once.
                    rebuilds: 1,
                })
                .await;
        };

        // Corruption, not an empty graph: starting from nothing here would
        // silently build a second disconnected component.
        let Some(entry) = self.store.get_node_advisory(meta.entry_point).await? else {
            return Err(Error::VectorEntryPointNotFound {
                entry_point: meta.entry_point.0,
            });
        };

        if vector.len() != entry.vector.len() {
            return Err(crate::index::error::VectorDimensionMismatch {
                indexed: entry.vector.len(),
                got: vector.len(),
            }
            .into());
        }

        // Descend from the top, keeping only the closest node found so far,
        // down to the first layer this node will occupy.
        let mut current = self.candidate(&vector, entry);
        for layer in (top_level + 1..=meta.top_layer).rev() {
            if let Some(best) = self
                .search_greedy(&vector, current.id, layer)
                .await?
                .into_iter()
                .next()
            {
                current = best;
            }
        }

        // Stored before linking, unlike the reference. `add_link` prunes a
        // saturated neighbor by re-running the heuristic over its links, which
        // reads each from the store; a node that is not there yet reads as
        // absent and loses the back-link it was just given. The layers are
        // filled in by the second write below.
        // Replacing an entry point must not erase the routes used to find its
        // new neighbors. Keep the old links until the replacement is complete.
        let existing = self.store.get_node(id).await?;
        let existed = existing.as_ref().is_some_and(|node| !node.deleted);
        let mut pending = existing.unwrap_or_else(|| Node::new(id, vector.clone(), top_level));
        pending.vector = vector.clone();
        pending.deleted = false;
        self.store.put_node(pending).await?;

        let mut layers: Vec<Vec<NodeId>> = vec![Vec::new(); top_level + 1];
        let mut entry_points = vec![current.clone()];
        // Stale self-links a lazy purge below finds in a graph written before
        // this code: they are waste a rebuild reclaims, so they feed its
        // trigger even before anything counts them wholesale.
        let mut purged_self_links: u64 = 0;
        for layer in (0..=meta.top_layer.min(top_level)).rev() {
            let found = self
                .search_layer(
                    &vector,
                    entry_points,
                    self.params.ef_construction,
                    layer,
                    &|candidate: NodeId| candidate != id,
                )
                .await?;

            let selected = self.select_neighbors(&found, self.params.m);
            layers[layer] = selected.iter().map(|c| c.id).collect();

            let max_links = self.params.max_links(layer);
            for neighbor in &selected {
                purged_self_links +=
                    u64::from(self.add_link(neighbor.id, id, layer, max_links).await?);
            }

            // Every neighbor found here seeds the next layer down, not just the
            // closest: narrowing to one point too early costs recall.
            // The replacement may be alone on an upper layer. It still routes
            // to lower layers even though it cannot be its own neighbor.
            entry_points = if found.is_empty() {
                vec![current.clone()]
            } else {
                found
            };
        }

        let isolated = layers[0].is_empty();
        self.store
            .put_node(Node {
                id,
                vector,
                layers,
                deleted: false,
            })
            .await?;

        if top_level > meta.top_layer || isolated {
            // Entry-point/height replacement must preserve concurrent counters
            // and routing changes: validate the full record before a put.
            meta = self
                .store
                .get_meta()
                .await?
                .ok_or_else(|| Error::Other("vector metadata disappeared".into()))?;
            if top_level > meta.top_layer {
                meta.entry_point = id;
                meta.top_layer = top_level;
            }
            if isolated {
                meta.entry_point = id;
            }
            meta.live = meta.live.saturating_add(u64::from(!existed));
            meta.waste = meta.waste.saturating_add(purged_self_links);
            self.store.put_meta(meta).await
        } else {
            self.store
                .add_counts(i64::from(!existed), purged_self_links)
                .await
        }
    }

    /// Adds a back-link from `from` to `to`, pruning `from` back to
    /// `max_links` if that pushed it over. A link can outlive the node it
    /// points at; that is skipped, since one fewer link costs only recall.
    async fn add_link(
        &mut self,
        from: NodeId,
        to: NodeId,
        layer: usize,
        max_links: usize,
    ) -> Result<bool> {
        let Some(mut node) = self.store.get_node_for_links(from).await? else {
            return Ok(false);
        };
        let links = node.neighbors(layer);
        let structural = layer >= node.layers.len()
            || links.contains(&from)
            || (!links.contains(&to) && links.len() >= max_links);
        if !structural {
            // Concurrent additions may temporarily exceed the degree target.
            // The next pruning pass uses a validated replacement.
            self.store.add_link(from, layer, to).await?;
            return Ok(false);
        }
        let Some(validated) = self.store.get_node(from).await? else {
            return Ok(false);
        };
        node = validated;

        // `from`'s own height was drawn at random and may be below `layer`.
        while node.layers.len() <= layer {
            node.layers.push(Vec::new());
        }
        let before = node.layers[layer].len();
        node.layers[layer].retain(|id| *id != from);
        let purged_self_link = node.layers[layer].len() != before;
        if !node.layers[layer].contains(&to) {
            node.layers[layer].push(to);
        }

        if node.layers[layer].len() > max_links {
            let links = node.layers[layer].clone();
            let candidates = self.candidates_from_ids(&node.vector, &links).await?;
            let selected = self.select_neighbors(&candidates, max_links);
            node.layers[layer] = selected.iter().map(|c| c.id).collect();
        }

        self.store.put_node(node).await?;
        Ok(purged_self_link)
    }
}
