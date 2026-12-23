//! Chunks a local write keeps, which another node may have sent without their
//! vectors.

use query::error::{QueryError, Result};
use rapidhash::RapidHashSet;

use super::plan::without_vector;
use crate::chunk::sync::ChunkCollection;
use crate::owed::Asks;

/// Owes the chunks `kept` the vectors they lack, in the write that keeps them.
/// One owed already has two notes then, and the page that meets both embeds it once.
pub(crate) async fn owe_kept(target: &ChunkCollection, kept: &[u64], asks: &Asks) -> Result<()> {
    let collection = &target.collection;
    let vectors: RapidHashSet<String> = collection
        .schema()
        .vector_embeddings
        .iter()
        .map(|embedding| embedding.field_name.clone())
        .collect();
    if vectors.is_empty() {
        return Ok(());
    }
    let failed = |e: crate::error::Error| QueryError::execution(format!("chunk read failed: {e}"));
    for &item in kept {
        let hint = collection
            .read_stored_hint(&target.datastore, item)
            .await
            .map_err(failed)?;
        let Some(chunk) = hint else { continue };
        // Only the skip has to hold at commit: a note too many is dropped.
        let owes = !without_vector(collection, &chunk).is_empty()
            || collection
                .read_fields(&target.datastore, item, &vectors)
                .await
                .map_err(failed)?
                .is_some_and(|chunk| !without_vector(collection, &chunk).is_empty());
        if owes {
            super::owe(target, item, asks).await?;
        }
    }
    Ok(())
}
