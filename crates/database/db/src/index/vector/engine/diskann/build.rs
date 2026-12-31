//! Training and the first build.

use std::sync::Arc;

use super::codec::{self, GraphState, Trained};
use super::record::ClusterSizes;
use super::DiskAnn;
use crate::index::error::{Error, Result};
use crate::index::vector::engine::ivf;
use crate::index::vector::quantize::{KMeans, ProductQuantizer, Reservoir, Sampler};
use crate::index::vector::store::{NodeId, VectorNodeStore};
use defra_core::vector::squared_euclidean;

impl<S> DiskAnn<S>
where
    S: VectorNodeStore,
{
    /// Whether at least `wanted` live vectors are stored, counting no further.
    /// A count below `wanted` is a point read and needs no scan. A count at or
    /// above `wanted` is only advisory: a paged clear removes nodes before it
    /// reaches the counter key, so the stored count can still name vectors the
    /// epoch no longer has. The existing bounded scan confirms it before any
    /// training decision, and a store written before the count existed takes
    /// the same scan until a write initializes it.
    pub(super) async fn live_count_at_least(&self, wanted: u64) -> Result<bool> {
        if let Some(live) = self.untrained_live_count().await? {
            return match u64::try_from(live) {
                Ok(live) if live < wanted => Ok(false),
                Ok(_) => self.scanned_live_count_at_least(wanted).await,
                Err(_) => Ok(false),
            };
        }
        self.scanned_live_count_at_least(wanted).await
    }

    /// Whether the store holds at least `wanted` live vectors, stopping the
    /// scan as soon as the answer is yes.
    async fn scanned_live_count_at_least(&self, wanted: u64) -> Result<bool> {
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

    /// Trains the quantizer from a byte-bounded sample, then inserts every
    /// stored vector into the graph, the medoid first so it is the entry.
    pub(super) async fn train_and_build(&mut self) -> Result<()> {
        let mut dimensions = 0;
        let mut reservoir = None;
        // The insert pass writes the store, which the scan holds borrowed, so
        // the ids are collected first.
        let mut ids = Vec::new();
        let sample_bytes = self.params.sample_bytes as usize;
        let seed = self.seed;
        self.store()
            .iterate_nodes(&mut |node| {
                let sample = reservoir.get_or_insert_with(|| {
                    dimensions = node.vector.len();
                    Reservoir::new(dimensions, sample_bytes, seed)
                });
                if node.vector.len() != dimensions {
                    return Err(crate::index::error::VectorDimensionMismatch {
                        indexed: dimensions,
                        got: node.vector.len(),
                    }
                    .into());
                }
                sample.offer(&node.vector);
                ids.push(node.id);
                Ok(())
            })
            .await?;
        let reservoir = reservoir.ok_or_else(|| {
            Error::Other("vector index: nothing to train a DISKANN build on".into())
        })?;
        self.params.validate_dimensions(dimensions)?;

        let m = self.params.resolved_m(dimensions);
        let quantizer =
            ProductQuantizer::train(&KMeans::new(seed), reservoir.as_flat(), dimensions, m)?;
        for (sub, book) in quantizer.books().iter().enumerate() {
            self.store_mut()
                .put_aux(
                    codec::CODEBOOK,
                    &(sub as u32).to_be_bytes(),
                    &ivf::encode_centroids(book),
                )
                .await?;
        }
        quantizer.prepare_encode();
        let _ = self.quantizer.set(Arc::new(quantizer));

        let medoid = self
            .nearest_to_mean(reservoir.as_flat(), dimensions)
            .await?;
        let trained = Trained {
            dimensions: dimensions as u32,
            m: m as u32,
            training: Some(rand::random()),
        };
        let mut graph = GraphState::default();
        let mut sizes = ClusterSizes::default();
        for id in std::iter::once(medoid).chain(ids.into_iter().filter(|id| *id != medoid)) {
            let Some(node) = self.store().get_node(id).await? else {
                continue;
            };
            self.graph_insert(&trained, &mut graph, &mut sizes, id, &node.vector)
                .await?;
            // The node's vector is the document's from here on, so the copy
            // the untrained scan needed is dropped now that the graph ranks
            // by codes and re-ranks from the document.
            if self.nodes_hold_no_vector() && !node.vector.is_empty() {
                self.write_node(id, Vec::new()).await?;
            }
        }
        self.put_graph_state(&graph).await?;
        // Written last: an insert reads this to decide the index is trained.
        self.store_mut()
            .put_aux(codec::TRAINED, b"", &codec::encode_trained(&trained))
            .await
    }

    /// The stored node nearest the sample's mean: the walk's start, so every
    /// walk begins near the middle of the data.
    async fn nearest_to_mean(&self, sample: &[f32], dimensions: usize) -> Result<NodeId> {
        let mut mean = vec![0.0f32; dimensions];
        let rows = sample.chunks_exact(dimensions);
        let count = rows.len().max(1) as f32;
        for row in rows {
            for (slot, value) in mean.iter_mut().zip(row) {
                *slot += value / count;
            }
        }
        let mut best: Option<(f64, NodeId)> = None;
        self.store()
            .iterate_nodes(&mut |node| {
                let distance = squared_euclidean(&mean, &node.vector);
                if best.is_none_or(|(nearest, _)| distance < nearest) {
                    best = Some((distance, node.id));
                }
                Ok(())
            })
            .await?;
        best.map(|(_, id)| id)
            .ok_or_else(|| Error::Other("vector index: nothing to build a DISKANN graph on".into()))
    }
}
