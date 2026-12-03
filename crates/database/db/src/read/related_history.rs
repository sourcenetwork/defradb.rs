use cid::Cid;
use datastore::NamespaceView;
use storage::corekv::{AppendLog, IterOptions};
use storage::namespace::Namespace;

use crate::error::{Error, Result};

fn log(doc: u64) -> AppendLog {
    // One head gives independent document histories a common order.
    AppendLog::new(
        b"/arrival/history/head".to_vec(),
        format!("/arrival/history/doc/{doc:016x}/").into_bytes(),
    )
}

fn once_key(doc: u64, cid: &Cid) -> Vec<u8> {
    format!("/arrival/history/once/{doc:016x}/{cid}").into_bytes()
}

pub(crate) async fn record(
    headstore: &NamespaceView,
    doc: u64,
    cid: &Cid,
) -> storage::corekv::Result<()> {
    headstore
        .sibling(Namespace::Systemstore)
        .append(&log(doc), &cid.to_bytes(), Some(&once_key(doc, cid)))
        .await
}

/// Where a parent version sits in the commit order.
pub(super) enum Cutoff {
    /// Committed at this position.
    At(u64),
    /// Written by the reading transaction itself and not committed yet: it
    /// follows everything committed and the transaction's own earlier writes.
    Pending,
}

/// The cutoff of `cid` in `doc`'s history: its committed position, or
/// `Pending` when the reading transaction appended it and has not committed.
pub(super) async fn cutoff(store: &NamespaceView, doc: u64, cid: &Cid) -> Result<Option<Cutoff>> {
    if let Some(position) = position(store, doc, cid).await? {
        return Ok(Some(Cutoff::At(position)));
    }
    let entry = cid.to_bytes();
    Ok(store
        .appended(&log(doc))
        .await?
        .contains(&entry)
        .then_some(Cutoff::Pending))
}

/// The versions of `doc` this transaction appended and has not committed.
pub(super) async fn pending_versions(store: &NamespaceView, doc: u64) -> Result<Vec<Vec<u8>>> {
    Ok(store.appended(&log(doc)).await?)
}

/// Drops `doc`'s history entries, for a purge: nothing reads a purged short
/// ID's history again. Its once keys stay: regolith writes them only through
/// `append` and has no way yet to drop them.
pub(crate) async fn forget(systemstore: &NamespaceView, doc: u64) -> Result<()> {
    let log = log(doc);
    let prefix = log.entry_prefix().to_vec();
    let mut iter = systemstore
        .iterator(
            IterOptions::new()
                .with_prefix(prefix.clone())
                .with_keys_only(true),
        )
        .await?;
    let mut positions = Vec::new();
    while let Some(pair) = iter.next().await? {
        let position = std::str::from_utf8(&pair.key[prefix.len()..])
            .ok()
            .and_then(|digits| digits.parse::<u64>().ok())
            .ok_or_else(|| Error::Serialization("invalid document history entry key".into()))?;
        positions.push(position);
    }
    iter.close().await?;
    for position in positions {
        systemstore.truncate_log(&log, position..=position).await?;
    }
    Ok(())
}

pub(super) async fn position(store: &NamespaceView, doc: u64, cid: &Cid) -> Result<Option<u64>> {
    store
        .get(&once_key(doc, cid))
        .await?
        .map(|bytes| {
            bytes
                .as_ref()
                .try_into()
                .map(u64::from_be_bytes)
                .map_err(|_| Error::Serialization("invalid document history position".into()))
        })
        .transpose()
}

/// `doc`'s committed versions up to `cutoff`, newest first; every committed
/// version for a `Pending` cutoff.
pub(super) async fn versions_through(
    store: &NamespaceView,
    doc: u64,
    cutoff: &Cutoff,
) -> Result<Box<dyn storage::corekv::Iterator>> {
    let log = log(doc);
    let mut options = IterOptions::new()
        .with_prefix(log.entry_prefix().to_vec())
        .with_reverse(true);
    if let Cutoff::At(position) = cutoff {
        let mut end = log.entry_key(*position);
        end.push(0);
        options = options.with_end(end);
    }
    Ok(store.iterator(options).await?)
}
