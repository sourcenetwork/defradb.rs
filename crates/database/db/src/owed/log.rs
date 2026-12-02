//! Reading a target's log of owed items (`proofs/lean/OwedNote.lean`).

use datastore::NamespaceView;
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{AppendLog, IterOptions};

use super::{Error, Result};

/// A log key ends in its position as this many decimal digits.
const POSITION_DIGITS: usize = 20;

/// An item as its log entry holds it.
pub(crate) fn item_bytes(item: u64) -> [u8; 8] {
    item.to_be_bytes()
}

/// The item a log entry holds.
pub(crate) fn item(entry: &[u8]) -> Result<u64> {
    entry
        .try_into()
        .map(u64::from_be_bytes)
        .map_err(|_| Error::NotAnItem)
}

/// The position a log entry key ends in.
pub(crate) fn position(key: &[u8]) -> Result<u64> {
    key.len()
        .checked_sub(POSITION_DIGITS)
        .and_then(|start| std::str::from_utf8(&key[start..]).ok())
        .and_then(|digits| digits.parse().ok())
        .ok_or(Error::NoPosition)
}

/// Up to `size` of the oldest entries of `log`, as positions and items.
/// Entries committed after `datastore`'s snapshot take later positions.
pub(crate) async fn first_page(
    datastore: &NamespaceView,
    log: &AppendLog,
    size: usize,
) -> Result<Vec<(u64, u64)>> {
    let mut iter = datastore
        .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
        .await?;
    let mut entries = Vec::new();
    while entries.len() < size {
        let Some(pair) = iter.next().await? else {
            break;
        };
        entries.push((position(&pair.key)?, item(&pair.value)?));
    }
    iter.close().await?;
    Ok(entries)
}

/// Every item `log` owes as `datastore` sees it, with those its own
/// transaction appended, which have no position yet.
pub(crate) async fn waiting(
    datastore: &NamespaceView,
    log: &AppendLog,
) -> Result<RapidHashSet<u64>> {
    let mut items = RapidHashSet::new();
    let mut iter = datastore
        .iterator(IterOptions::default().with_prefix(log.entry_prefix().to_vec()))
        .await?;
    while let Some(pair) = iter.next().await? {
        items.insert(item(&pair.value)?);
    }
    iter.close().await?;
    for entry in datastore.appended(log).await? {
        items.insert(item(&entry)?);
    }
    Ok(items)
}
