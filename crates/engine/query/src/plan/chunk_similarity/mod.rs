//! `SIMILARITY` on a parent whose embedding lives on its `@chunk` collection,
//! and the routed search of the chunks themselves.

mod best;
mod explain;
mod listed;
mod nearest;
mod node;
mod passages;
mod routed;
mod search;
mod target;
mod widen;

pub use node::ChunkSimilarityNode;
pub(crate) use node::ListedInRow;
pub use passages::ChunkPassageScanNode;
pub use routed::ChunkSimilarityScanNode;
pub(crate) use target::ChunkTarget;
