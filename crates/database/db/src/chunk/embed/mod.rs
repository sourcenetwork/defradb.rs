//! The vectors of chunks, made after the write that made the chunks commits.
//!
//! The write owes each new chunk a vector in its own transaction (`crate::owed`).
//! The drain asks the model outside any transaction and writes the vectors back
//! in one, as updates of their chunks (`proofs/tla/EmbedAfterCommit.tla`).

mod apply;
mod ask;
mod error;
pub(crate) mod gone;
mod kept;
mod kind;
mod pace;
mod plan;
mod rehearse;
mod status;
mod update;

#[cfg(test)]
mod race_tests;

pub use error::Error;
pub use kind::KIND;
pub use status::EmbeddingStatus;

pub(crate) use kept::owe_kept;
pub(crate) use kind::{kind, target, Paces};

use query::error::{QueryError, Result};

use crate::chunk::sync::ChunkCollection;
use crate::owed::{Asks, Requests};

/// Owes the chunk `doc_short_id` its vector, in the transaction that makes it.
pub(crate) async fn owe(target: &ChunkCollection, doc_short_id: u64, asks: &Asks) -> Result<()> {
    let short_id = target.collection.resolved_root_id();
    crate::owed::owe(
        &target.datastore,
        &storage::keys::chunk_embed_log(short_id),
        self::target(short_id),
        doc_short_id,
        Some(asks),
    )
    .await
    .map_err(|e| QueryError::execution(format!("failed to owe a chunk its vector: {e}")))
}

/// What one write's owed chunks share, so it asks for each drain once.
pub(crate) fn asks(requests: &Requests, target: &ChunkCollection) -> Asks {
    Asks::new(
        requests.clone(),
        [self::target(target.collection.resolved_root_id())],
    )
}
