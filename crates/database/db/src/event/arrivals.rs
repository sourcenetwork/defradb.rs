use std::sync::Arc;

use crate::error::{Error, Result};
use crate::txn::DbTxn;
use datastore::NamespaceView;
use query::fetcher::{
    DocumentArrival, DocumentArrivalOptions, DocumentArrivalPage, DocumentReader,
};
use storage::corekv::AppendLog;

fn head_key(collection: u32) -> Vec<u8> {
    format!("/arrival/{collection}/head").into_bytes()
}
fn row_key(collection: u32, cursor: u64) -> Vec<u8> {
    format!("/arrival/{collection}/row/{cursor:020}").into_bytes()
}
fn log(collection: u32) -> AppendLog {
    AppendLog::new(
        head_key(collection),
        format!("/arrival/{collection}/row/").into_bytes(),
    )
}

/// The last cursor retired by a full truncate. This is ordinary metadata,
/// not a Log key: an append must validate the generation it chose.
fn floor_key(collection: u32) -> Vec<u8> {
    format!("/arrival-floor/{collection}").into_bytes()
}

/// The first ticket for each DocID uses the historical key. A returning
/// DocID uses the current cutoff only once its first ticket is retired.
fn doc_key(collection: u32, floor: u64, doc: &str) -> Vec<u8> {
    if floor == 0 {
        format!("/arrival/{collection}/doc/{doc}").into_bytes()
    } else {
        format!("/arrival/{collection}/generation/{floor}/{doc}").into_bytes()
    }
}

fn decode_cursor(bytes: &[u8]) -> Result<u64> {
    Ok(u64::from_be_bytes(bytes.try_into().map_err(|_| {
        Error::Serialization("invalid arrival cursor".into())
    })?))
}

async fn number(store: &NamespaceView, key: &[u8]) -> Result<u64> {
    store
        .get(key)
        .await?
        .as_deref()
        .map_or(Ok(0), decode_cursor)
}

pub(crate) async fn head(store: &NamespaceView, collection: u32) -> Result<u64> {
    number(store, &head_key(collection)).await
}

/// Retire the marked snapshot, never a newer head. Concurrent truncates
/// serialize on the ordinary floor key; an older cut cannot move it back.
pub(crate) async fn retire(store: &NamespaceView, collection: u32, through: u64) -> Result<()> {
    let key = floor_key(collection);
    if through > number(store, &key).await? {
        store.set(&key, &through.to_be_bytes()).await?;
    }
    Ok(())
}

/// A returning DocID may arrive while an earlier snapshot is being marked.
/// Keep its generation with the append so a later cut below its ticket does
/// not hide it from by-ID readers or allow a second ticket.
fn generation_key(collection: u32, doc: &str) -> Vec<u8> {
    format!("/arrival-generation/{collection}/{doc}").into_bytes()
}

/// Reclaim only the retired prefix, even if new documents have arrived.
pub(crate) async fn drop_rows(
    db: &Arc<crate::database::DB>,
    collection: u32,
    through: u64,
) -> Result<()> {
    super::update_retention::drop_through(db, log(collection), through).await
}

/// Queue an arrival in the document transaction. Its cursor is assigned in
/// commit order and cannot be read until that transaction commits.
pub(crate) async fn record(store: &NamespaceView, collection: u32, doc: &str) -> Result<()> {
    let mut key = doc_key(collection, 0, doc);
    let first = number(store, &key).await?;
    // A transaction creating a new DocID may commit after a concurrent
    // truncate. Its first ticket cannot be in the retired prefix, so avoid
    // registering a read of the shared cutoff for that transaction.
    if first != 0 {
        let floor = number(store, &floor_key(collection)).await?;
        if first <= floor {
            let pointer = generation_key(collection, doc);
            let previous = number(store, &pointer).await?;
            if previous != floor {
                if previous != 0
                    && number(store, &doc_key(collection, previous, doc)).await? > floor
                {
                    return Ok(());
                }
                store.set(&pointer, &floor.to_be_bytes()).await?;
            }
            key = doc_key(collection, floor, doc);
        }
    }
    store
        .append(&log(collection), doc.as_bytes(), Some(&key))
        .await
        .map_err(Error::from)
}

/// One page of the journal as `reader` may see it.
///
/// `txn` reads the rows, their documents' deletion state and, through the
/// reader's provider bound to `txn`, the access decision: the same gate as
/// the update journal (`updates::read`). A row the gate hides still moves
/// `next` past it.
pub(crate) async fn read(
    db: Option<&crate::database::DB>,
    txn: &DbTxn,
    options: &DocumentArrivalOptions,
    reader: &DocumentReader<'_>,
) -> Result<DocumentArrivalPage> {
    let collection = txn
        .get_collection(&options.collection)
        .await?
        .ok_or_else(|| Error::CollectionNotFound(options.collection.clone()))?;
    collection.schema().require_history("_documentArrivals")?;
    let page = rows(txn, collection.resolved_root_id(), options).await?;

    let bound = reader.acp.bind_read_transaction(txn.acpstore()?);
    let reader = DocumentReader {
        context: reader.context,
        acp: bound.as_deref().unwrap_or(reader.acp),
        projection: reader.projection,
        identity: reader.identity,
    };
    let mut gate = super::gate::Gate::new(txn, &collection, &reader)?;
    for entry in &page.entries {
        gate.decide(&entry.doc_id).await?;
    }
    if bound.is_none() {
        gate.confirm(db, txn).await?;
    }
    Ok(DocumentArrivalPage {
        entries: page
            .entries
            .into_iter()
            .filter(|entry| gate.admits(&entry.doc_id))
            .collect(),
        ..page
    })
}

/// Every stored row of the page, hidden or not.
async fn rows(
    txn: &DbTxn,
    collection: u32,
    options: &DocumentArrivalOptions,
) -> Result<DocumentArrivalPage> {
    let store = txn.systemstore()?;
    let head = number(&store, &head_key(collection)).await?;
    if options.after > head {
        return Err(Error::InvalidDocument(
            "arrival cursor is beyond this node's collection head".into(),
        ));
    }
    let floor = store
        .get_parts(&floor_key(collection), &[])
        .await?
        .as_deref()
        .map_or(Ok(0), decode_cursor)?;
    let after = options.after.max(floor);
    let limit = options.limit.min(1024);
    let mut entries = Vec::new();
    let next;
    if after == head {
        next = head;
    } else if let Some(ids) = &options.doc_ids {
        for id in ids {
            let first = number(&store, &doc_key(collection, 0, id)).await?;
            let cursor = if first != 0 && first <= floor {
                // Like the floor, the pointer only shapes this snapshot's page.
                // A later append must not invalidate an unrelated write.
                let generation = store
                    .get_parts(&generation_key(collection, id), &[])
                    .await?
                    .as_deref()
                    .map_or(Ok(0), decode_cursor)?;
                if generation == 0 {
                    continue;
                }
                number(&store, &doc_key(collection, generation, id)).await?
            } else {
                first
            };
            if cursor > after && cursor <= head {
                entries.push(DocumentArrival {
                    cursor,
                    doc_id: id.clone(),
                });
            }
        }
        entries.sort_by_key(|entry| entry.cursor);
        entries.dedup_by_key(|entry| entry.cursor);
        entries.truncate(limit as usize);
        next = entries.last().map_or(head, |entry| entry.cursor);
    } else {
        next = head.min(after.saturating_add(limit));
        for cursor in after + 1..=next {
            let bytes = store
                .get(&row_key(collection, cursor))
                .await?
                .ok_or_else(|| Error::Serialization("missing arrival row".into()))?;
            let doc_id = String::from_utf8(bytes.to_vec())
                .map_err(|e| Error::Serialization(e.to_string()))?;
            entries.push(DocumentArrival { cursor, doc_id });
        }
    }
    Ok(DocumentArrivalPage {
        head,
        next,
        entries,
    })
}

#[cfg(test)]
#[path = "../../tests/read/arrival_transactions.rs"]
mod tests;
