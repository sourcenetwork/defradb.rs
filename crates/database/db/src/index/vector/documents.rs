//! Where a node's full vector lives once an index stops keeping its own copy:
//! the document it came from.
//!
//! A DiskANN record ranks edges by a product-quantized code, and a search
//! re-ranks its final candidates by the full vector. That vector is the
//! document's field value, so a trained index need not keep a second copy of
//! it: its node values hold an id and a tombstone only, and a read fills the
//! vector in from the document.
//!
//! Reading it there goes through the caller's transaction, on the snapshot the
//! search runs on, so an updated document re-ranks by its new vector, and a
//! deleted one is dropped rather than resurfacing with the vector the index
//! still remembers.
//!
//! A node whose document holds no vector -- deleted, or the field cleared --
//! reads as a tombstone: never returned, and removed by the next
//! consolidation. An index built without one of these keeps its vectors in its
//! nodes, as every index did before this layout.

use defra_core::vector::{Element, Metric};
use document::NormalValue;
use schema::IndexDescription;

use super::store::NodeId;
use crate::collection::Collection;
use crate::index::error::Result;
use crate::index::manager::IndexManager;

/// The field a vector index reads its full vectors from: where the document
/// holding node `id` is, and how to read the field's value out of it.
#[derive(Debug, Clone)]
pub struct VectorField {
    collection_id: String,
    field: String,
    crdts: crdt::Crdts,
    metric: Metric,
    /// Whether the index may leave a node's vector out of its stored value.
    /// Reading a node whose value holds none is always allowed; writing one is
    /// only when the stored documents are what the index was built from.
    drops_vectors: bool,
}

impl VectorField {
    /// The field `desc` indexes on `collection`.
    ///
    /// `None` when `desc` is not a `CodesOnly` DiskANN index over one of the
    /// collection's fields: any other index keeps its vectors in its nodes and
    /// reads no document. The field is there to read whatever the collection's history:
    /// a node with no vector of its own was written when the document was its
    /// source, and a collection that has since gained a lens transform
    /// rebuilds its indexes, rewriting every node.
    ///
    /// Whether the index may *write* such nodes is the collection's say: not
    /// for one any version of whose history was reached through a lens
    /// transform. A reindex indexes the migrated documents, and a migrated
    /// value is not always the one stored, so a node written without its vector
    /// would be re-ranked by bytes that disagree with what the index recorded.
    pub fn on(collection: &Collection, desc: &IndexDescription) -> Option<Self> {
        Self::new(collection.collection_id(), collection.crdts(), desc).map(|field| Self {
            drops_vectors: collection.stored_values_are_indexed(),
            ..field
        })
    }

    /// [`on`](Self::on) from the pieces, for a collection that is not at hand.
    /// An index opened with it reads nodes that hold no vector but never writes
    /// one.
    pub fn new(collection_id: &str, crdts: &crdt::Crdts, desc: &IndexDescription) -> Option<Self> {
        if !desc.is_codes_only() {
            return None;
        }
        let vector = desc.vector()?;
        if collection_id.is_empty() {
            return None;
        }
        Some(Self {
            collection_id: collection_id.to_string(),
            field: desc.fields.first()?.name.clone(),
            crdts: crdts.clone(),
            metric: vector.metric.engine_metric(),
            drops_vectors: false,
        })
    }

    /// Whether the index may write a node without its vector.
    pub fn drops_vectors(&self) -> bool {
        self.drops_vectors
    }

    pub fn field(&self) -> &str {
        &self.field
    }

    /// The key the document holding `id` is stored under.
    pub fn key(&self, id: NodeId) -> Vec<u8> {
        storage::keys::doc_key(&self.collection_id, id.0)
    }

    /// The field's vector as the stored document value holds it, prepared the
    /// way the index stores a vector: narrowed to `f32` and, under cosine,
    /// scaled to unit length. That is what makes a distance against it equal
    /// to one against the vector the index used to keep.
    ///
    /// `None` when the document has no such field, or holds no vector in it:
    /// the node it names is a tombstone.
    pub fn decode(&self, bytes: &[u8]) -> Result<Option<Vec<f32>>> {
        // Only the indexed field: a re-rank reads one value per candidate, not
        // the candidate's whole document.
        Ok(
            crdt::stored::field_from_storage(bytes, &self.field, &self.crdts)?
                .as_ref()
                .and_then(|value| self.prepare(value)),
        )
    }

    /// The value prepared the way the index stores a vector, or `None` for one
    /// a document write would not have indexed: empty, or with no direction
    /// under cosine. Answering `None` there is what keeps a node a tombstone
    /// once its document's field is cleared, rather than ranking zero against
    /// every query.
    fn prepare(&self, value: &NormalValue) -> Option<Vec<f32>> {
        // A write indexes a numeric JSON array as the vector it holds, so a
        // read of the document does too: `[3, 4.5, 0, 0]` is stored as JSON,
        // not as a float array.
        let value = IndexManager::vector_value(value);
        match &value {
            NormalValue::Float32Array(vector) => self.prepared(vector),
            NormalValue::Float64Array(vector) => self.prepared(vector),
            NormalValue::IntArray(vector) => self.prepared(vector),
            NormalValue::NillableFloat32Array(Some(vector)) => self.prepared(vector),
            NormalValue::NillableFloat64Array(Some(vector)) => self.prepared(vector),
            NormalValue::NillableIntArray(Some(vector)) => self.prepared(vector),
            _ => None,
        }
    }

    /// [`prepare`](Self::prepare) of one vector as it arrived. Whether it has a
    /// direction is asked of those values, as the write asked it
    /// (`VectorIndex::has_direction`): asked of the narrowed ones it can come
    /// out the other way for a vector at the edge of `f32`, and the node a
    /// write stored would read as a tombstone.
    fn prepared<T>(&self, vector: &[T]) -> Option<Vec<f32>>
    where
        T: Element,
    {
        (!vector.is_empty() && self.metric.has_direction(vector))
            .then(|| self.metric.prepare(vector))
    }
}
