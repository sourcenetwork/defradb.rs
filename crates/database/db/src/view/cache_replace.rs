use datastore::NamespaceView;
use storage::corekv::{IterOptions, Key};
use storage::keys::datastore::ViewCacheKey;

/// Replaces the cached rows of the view `collection_id` with `rows` in the
/// transaction behind `datastore`. The old key range is read with
/// validation, so a row another transaction adds after the scan makes this
/// one conflict at commit instead of surviving the replacement.
pub(super) async fn replace_cache_rows(
    datastore: &NamespaceView,
    collection_id: u32,
    rows: &[Vec<u8>],
) -> storage::corekv::Result<()> {
    let prefix = ViewCacheKey::collection_prefix(collection_id);
    let opts = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = datastore.iterator(opts).await?;
    let mut old_keys = Vec::new();
    while let Some(pair) = iter.next().await? {
        old_keys.push(pair.key.to_vec());
    }
    iter.close().await?;
    for key in old_keys {
        datastore.delete(&key).await?;
    }
    for (index, row) in rows.iter().enumerate() {
        let key = ViewCacheKey::new(collection_id, index as u64);
        datastore.set(&key.bytes(), row).await?;
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../tests/view/cache_replace.rs"]
mod tests;
