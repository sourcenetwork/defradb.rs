//! How long the update journal keeps its rows, and what a reader is told
//! about a cursor whose rows are gone.
//!
//! A row stays until its collection is truncated in full. That truncate drops
//! the rows from the oldest one still kept up to the head it read, so the rows
//! a snapshot holds are always one run from the oldest kept row to the head,
//! and the head keeps counting: no cursor is handed out twice
//! (`proofs/tla/UpdateJournalRetention.tla`).

use std::sync::Arc;

use datastore::NamespaceView;
use storage::corekv::{AppendLog, IterOptions};

use super::updates::{log, row_prefix, stored_head};
use crate::error::{Error, Result};

/// The most rows one transaction drops: each costs one buffered delete.
const SLICE: u64 = 1024;

/// Drop every row of `collection`'s journal up to the head it has now, in
/// slices of at most [`SLICE`] rows, each committed before the next begins.
///
/// Every slice starts at the oldest row still kept, so a crash or a concurrent
/// truncate leaves the dropped rows a prefix, and a slice run twice changes
/// nothing.
pub(crate) async fn drop_rows(db: &Arc<crate::database::DB>, collection: u32) -> Result<()> {
    let through = db
        .transact_db(move |txn| {
            Box::pin(async move { stored_head(&txn.systemstore()?, collection).await })
        })
        .await?;
    drop_through(db, log(collection), through).await
}

/// Both journals reclaim a bounded prefix, never a row appended after
/// the caller chose its cutoff.
pub(super) async fn drop_through(
    db: &Arc<crate::database::DB>,
    log: AppendLog,
    through: u64,
) -> Result<()> {
    if through == 0 {
        return Ok(());
    }
    loop {
        let layout = log.clone();
        let more = db
            .transact_db(move |txn| {
                let layout = layout.clone();
                Box::pin(async move {
                    let store = txn.systemstore()?;
                    let Some(first) = oldest_row(&store, layout.entry_prefix().to_vec()).await?
                    else {
                        return Ok(false);
                    };
                    if first > through {
                        return Ok(false);
                    }
                    let last = through.min(first.saturating_add(SLICE - 1));
                    store.truncate_log(&layout, first..=last).await?;
                    Ok(last < through)
                })
            })
            .await?;
        if !more {
            return Ok(());
        }
    }
}

/// The cursor of the oldest row `store` still holds under `prefix`, if any.
async fn oldest_row(store: &NamespaceView, prefix: Vec<u8>) -> Result<Option<u64>> {
    let prefix_len = prefix.len();
    let mut scan = store
        .iterator(IterOptions::new().with_prefix(prefix).with_keys_only(true))
        .await?;
    let first = scan.next().await;
    let closed = scan.close().await;
    let first = first?;
    closed?;
    first
        .map(|pair| {
            std::str::from_utf8(&pair.key[prefix_len..])
                .ok()
                .and_then(|cursor| cursor.parse().ok())
                .ok_or_else(|| Error::Serialization("invalid journal row key".into()))
        })
        .transpose()
}

/// Why the row after `after` is not in `store`: its rows were dropped, when
/// no row at or before it is kept and the head is past it, or else a missing
/// row.
pub(super) async fn missing_row(store: &NamespaceView, collection: u32, after: u64) -> Error {
    let oldest = match oldest_row(store, row_prefix(collection)).await {
        Ok(Some(first)) if first > after + 1 => first - 1,
        Ok(Some(_)) => return Error::Serialization("missing update row".into()),
        Ok(None) => match stored_head(store, collection).await {
            Ok(head) if head > after => head,
            Ok(_) => return Error::Serialization("missing update row".into()),
            Err(error) => return error,
        },
        Err(error) => return error,
    };
    Error::InvalidDocument(format!(
        "update cursor is no longer available on this node: resync the collection and read after cursor {oldest}"
    ))
}

#[cfg(test)]
#[path = "../../tests/read/update_retention.rs"]
mod tests;
