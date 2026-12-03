//! Shared zero-copy raw `DFV\x01` & short-ID index scan helpers for `db` fetchers.

use std::sync::Arc;

use datastore::NamespaceView;
use lens::TransformStore;
use query::error::{QueryError, Result};
use query::fetcher::RawDocEntry;
use query::planner::index_selection::{IndexScanParams, IndexScanType};
use rapidhash::{HashSetExt, RapidHashSet};
use storage::corekv::{IterOptions, Store};
use storage::index::IndexIterator;
use storage::keys::DELETED_KEY_PREFIX;
use storage::keys::doc_id_index::decode_doc_short_id;

use crate::collection::Collection;
use crate::collection::loader::get_collection_with_lazy_load;
use crate::database::DB;
use crate::index::IndexManager;
use crate::txn::LentTxn;

/// Load the set of deleted short IDs for `collection` in one prefix scan.
/// Returns `Ok(None)` when the collection has zero deletion markers, eliminating
/// per-document `datastore.has(&deleted_key)` point reads on clean collections.
pub(crate) async fn load_deleted_short_ids(
    collection: &Collection,
    datastore: &NamespaceView,
) -> Result<Option<RapidHashSet<u64>>> {
    let cid = &collection.schema().collection_id;
    let mut del_prefix = Vec::with_capacity(DELETED_KEY_PREFIX.len() + cid.len() + 1);
    del_prefix.extend_from_slice(DELETED_KEY_PREFIX);
    del_prefix.extend_from_slice(cid.as_bytes());
    del_prefix.push(b'/');
    let prefix_len = del_prefix.len();

    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(del_prefix).with_keys_only(true))
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;

    let Some(first) = iter
        .next()
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?
    else {
        iter.close()
            .await
            .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
        return Ok(None);
    };

    let mut deleted = RapidHashSet::new();
    if let Ok(sid) = decode_doc_short_id(&first.key[prefix_len..]) {
        deleted.insert(sid);
    }
    while let Some(pair) = iter
        .next()
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?
    {
        if let Ok(sid) = decode_doc_short_id(&pair.key[prefix_len..]) {
            deleted.insert(sid);
        }
    }
    iter.close()
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
    Ok(Some(deleted))
}

/// Stream raw collection blobs into `Vec<RawDocEntry>` without constructing `Document`s.
pub(crate) async fn scan_raw_collection_with_stores(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    show_deleted: bool,
    need_doc_id: bool,
    limit_hint: Option<usize>,
) -> Result<Vec<RawDocEntry>> {
    let deleted = if show_deleted {
        None
    } else {
        load_deleted_short_ids(collection, datastore).await?
    };

    let prefix = collection.collection_key_prefix();
    let prefix_len = prefix.len();
    let mut iter = datastore
        .iterator(IterOptions::new().with_prefix(prefix))
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;

    let mut out = match limit_hint {
        Some(lim) => Vec::with_capacity(lim.min(1024)),
        None => Vec::new(),
    };

    while let Some(pair) = iter
        .next()
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?
    {
        let Ok(short_id) = decode_doc_short_id(&pair.key[prefix_len..]) else {
            continue;
        };
        if let Some(ref del) = deleted {
            if del.contains(&short_id) {
                continue;
            }
        }
        let doc_id = if need_doc_id {
            let Some(id) = crate::docid::map::get_doc_id(systemstore, short_id)
                .await
                .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?
            else {
                continue;
            };
            Some(id)
        } else {
            None
        };
        out.push(RawDocEntry {
            short_id,
            raw_bytes: pair.value,
            doc_id,
        });
        if let Some(lim) = limit_hint {
            if out.len() >= lim {
                break;
            }
        }
    }

    iter.close()
        .await
        .map_err(|e| QueryError::execution(format!("storage error: {e}")))?;
    Ok(out)
}

/// Fetch raw blobs for explicit `short_ids` without constructing `Document`s.
pub(crate) async fn scan_raw_by_short_ids_with_stores(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    short_ids: &[u64],
    show_deleted: bool,
    need_doc_id: bool,
) -> Result<Vec<RawDocEntry>> {
    if short_ids.is_empty() {
        return Ok(Vec::new());
    }
    let deleted = if show_deleted {
        None
    } else {
        load_deleted_short_ids(collection, datastore).await?
    };

    let mut out = Vec::with_capacity(short_ids.len());
    for &short_id in short_ids {
        if let Some(ref del) = deleted {
            if del.contains(&short_id) {
                continue;
            }
        }
        let Some(raw_bytes) = datastore
            .get(&collection.doc_key(short_id))
            .await
            .map_err(|e| QueryError::execution(format!("storage error: {e}")))?
        else {
            continue;
        };
        let doc_id = if need_doc_id {
            let Some(id) = crate::docid::map::get_doc_id(systemstore, short_id)
                .await
                .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?
            else {
                continue;
            };
            Some(id)
        } else {
            None
        };
        out.push(RawDocEntry {
            short_id,
            raw_bytes,
            doc_id,
        });
    }
    Ok(out)
}

/// Resolve surviving short IDs to public `_docID` strings.
pub(crate) async fn resolve_doc_ids_with_store(
    systemstore: &NamespaceView,
    short_ids: &[u64],
) -> Result<Vec<Option<String>>> {
    let mut out = Vec::with_capacity(short_ids.len());
    for &sid in short_ids {
        let id = crate::docid::map::get_doc_id(systemstore, sid)
            .await
            .map_err(|e| QueryError::execution(format!("doc_id lookup error: {e}")))?;
        out.push(id);
    }
    Ok(out)
}

/// Collect deduplicated matching document short IDs directly from an index scan.
pub(crate) async fn index_scan_short_ids_with_stores(
    collection: &Collection,
    datastore: &NamespaceView,
    systemstore: &NamespaceView,
    lens_store: Option<&Arc<dyn TransformStore>>,
    params: &IndexScanParams,
    limit_hint: Option<usize>,
) -> Result<Vec<u64>> {
    let short_id = collection.resolved_root_id();
    let index_manager = IndexManager::from_indexes(
        short_id,
        collection.schema(),
        collection.write_indexes(),
        collection.crdts(),
    )
    .map_err(|e| QueryError::execution(format!("failed to create index manager: {e}")))?;

    let index = index_manager
        .read_index(datastore, systemstore, lens_store, collection, &params.index_name)
        .await
        .map_err(|e| QueryError::execution(e.to_string()))?
        .ok_or_else(|| {
            QueryError::execution(format!(
                "index '{}' not found on collection '{}'",
                params.index_name,
                collection.name()
            ))
        })?;

    async fn collect_iter<I: IndexIterator>(
        iter: &mut I,
        vf: Option<&query::planner::index_selection::ScanValueFilter>,
        limit: Option<usize>,
        seen: &mut RapidHashSet<u64>,
        out: &mut Vec<u64>,
    ) -> Result<()> {
        while let Some(entry) = iter
            .next()
            .await
            .map_err(|e| QueryError::execution(format!("index iteration error: {e}")))?
        {
            if let Some(filter) = vf {
                if let Some(first_value) = entry.values.first() {
                    if !filter.matches_value(first_value) {
                        continue;
                    }
                }
            }
            if seen.insert(entry.doc_short_id) {
                out.push(entry.doc_short_id);
                if let Some(lim) = limit {
                    if out.len() >= lim {
                        break;
                    }
                }
            }
        }
        Ok(())
    }

    let eff_limit = limit_hint.or_else(|| params.limit.map(|l| (l as usize).saturating_add(params.offset as usize)));
    let vf = params.value_filter.as_ref();
    let mut seen = RapidHashSet::new();
    let mut out = match eff_limit {
        Some(lim) => Vec::with_capacity(lim.min(1024)),
        None => Vec::new(),
    };

    match &params.scan_type {
        IndexScanType::ExactMatch { values } => {
            let mut iter = index
                .get(datastore, values)
                .await
                .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
            collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
        }
        IndexScanType::PrefixScan {
            prefix_values,
            reverse,
        } => {
            let mut iter = index
                .scan_prefix(datastore, prefix_values, *reverse)
                .await
                .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
            collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
        }
        IndexScanType::RangeScan {
            prefix_values,
            lower,
            upper,
            reverse,
        } => {
            let mut iter = index
                .scan_range(datastore, prefix_values, lower.clone(), upper.clone(), *reverse)
                .await
                .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
            collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
        }
        IndexScanType::InScan {
            values,
            suffix_values,
        } => {
            let is_composite = index.description().fields.len() > 1;
            let has_full_key = !suffix_values.is_empty()
                && suffix_values.len() == index.description().fields.len() - 1;
            for value in values {
                if has_full_key {
                    let mut key_values = vec![value.clone()];
                    key_values.extend(suffix_values.iter().cloned());
                    let mut iter = index
                        .get(datastore, &key_values)
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
                } else if is_composite {
                    let mut iter = index
                        .scan_prefix(datastore, std::slice::from_ref(value), false)
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
                } else {
                    let mut iter = index
                        .get(datastore, std::slice::from_ref(value))
                        .await
                        .map_err(|e| QueryError::execution(format!("index error: {e}")))?;
                    collect_iter(&mut iter, vf, eff_limit, &mut seen, &mut out).await?;
                }
                if let Some(lim) = eff_limit {
                    if out.len() >= lim {
                        break;
                    }
                }
            }
        }
        IndexScanType::OrScan { .. } | _ => {
            // Fall through to caller / generic OR path when OrScan or future variants appear.
            return Ok(Vec::new());
        }
    }

    Ok(out)
}

pub(crate) async fn autocommit_scan_raw_collection<S: Store + 'static>(
    db: &Arc<DB<S>>,
    collection_name: &str,
    show_deleted: bool,
    need_doc_id: bool,
    limit_hint: Option<usize>,
) -> Result<Vec<RawDocEntry>> {
    let collection = db
        .get_collection(collection_name)
        .map_err(|e| QueryError::execution(format!("db error: {e}")))?
        .ok_or_else(|| QueryError::collection_not_found(collection_name))?;
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| QueryError::execution(format!("failed to create txn: {e}")))?;
    let res = {
        let datastore = txn
            .datastore()
            .map_err(|e| QueryError::execution(format!("failed to get datastore: {e}")))?;
        let systemstore = txn
            .systemstore()
            .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
        scan_raw_collection_with_stores(
            &collection,
            &datastore,
            &systemstore,
            show_deleted,
            need_doc_id,
            limit_hint,
        )
        .await
    };
    let _ = txn.discard();
    res
}

pub(crate) async fn autocommit_scan_raw_by_short_ids<S: Store + 'static>(
    db: &Arc<DB<S>>,
    collection_name: &str,
    short_ids: &[u64],
    show_deleted: bool,
    need_doc_id: bool,
) -> Result<Vec<RawDocEntry>> {
    let collection = db
        .get_collection(collection_name)
        .map_err(|e| QueryError::execution(format!("db error: {e}")))?
        .ok_or_else(|| QueryError::collection_not_found(collection_name))?;
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| QueryError::execution(format!("failed to create txn: {e}")))?;
    let res = {
        let datastore = txn
            .datastore()
            .map_err(|e| QueryError::execution(format!("failed to get datastore: {e}")))?;
        let systemstore = txn
            .systemstore()
            .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
        scan_raw_by_short_ids_with_stores(
            &collection,
            &datastore,
            &systemstore,
            short_ids,
            show_deleted,
            need_doc_id,
        )
        .await
    };
    let _ = txn.discard();
    res
}

pub(crate) async fn autocommit_resolve_doc_ids<S: Store + 'static>(
    db: &Arc<DB<S>>,
    short_ids: &[u64],
) -> Result<Vec<Option<String>>> {
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| QueryError::execution(format!("failed to create txn: {e}")))?;
    let res = {
        let systemstore = txn
            .systemstore()
            .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
        resolve_doc_ids_with_store(&systemstore, short_ids).await
    };
    let _ = txn.discard();
    res
}

pub(crate) async fn autocommit_index_scan_short_ids<S: Store + 'static>(
    db: &Arc<DB<S>>,
    collection_name: &str,
    params: &IndexScanParams,
    limit_hint: Option<usize>,
    lens_store: Option<&Arc<dyn TransformStore>>,
    check_owed: bool,
) -> Result<Vec<u64>> {
    let collection = db
        .get_collection(collection_name)
        .map_err(|e| QueryError::execution(format!("db error: {e}")))?
        .ok_or_else(|| QueryError::collection_not_found(collection_name))?;
    let txn = db
        .new_txn(true)
        .await
        .map_err(|e| QueryError::execution(format!("failed to create txn: {e}")))?;
    let res = async {
        let datastore = txn
            .datastore()
            .map_err(|e| QueryError::execution(format!("failed to get datastore: {e}")))?;
        let systemstore = txn
            .systemstore()
            .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
        if check_owed {
            let owed = crate::definition::migration::reindex_owed(
                &systemstore,
                &collection.schema().collection_id,
            )
            .await
            .map_err(|e| QueryError::execution(format!("owed reindex read: {e}")))?;
            if owed {
                return Err(QueryError::IndexOwed(collection.schema().name.clone()));
            }
        }
        index_scan_short_ids_with_stores(
            &collection,
            &datastore,
            &systemstore,
            lens_store,
            params,
            limit_hint,
        )
        .await
    }
    .await;
    let _ = txn.discard();
    res
}

pub(crate) async fn txn_scan_raw_collection<S: Store + 'static>(
    txn: &LentTxn<S>,
    collection_name: &str,
    show_deleted: bool,
    need_doc_id: bool,
    limit_hint: Option<usize>,
) -> Result<Vec<RawDocEntry>> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load(&**txn, collection_name).await?;
    scan_raw_collection_with_stores(
        &collection,
        &datastore,
        &systemstore,
        show_deleted,
        need_doc_id,
        limit_hint,
    )
    .await
}

pub(crate) async fn txn_scan_raw_by_short_ids<S: Store + 'static>(
    txn: &LentTxn<S>,
    collection_name: &str,
    short_ids: &[u64],
    show_deleted: bool,
    need_doc_id: bool,
) -> Result<Vec<RawDocEntry>> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load(&**txn, collection_name).await?;
    scan_raw_by_short_ids_with_stores(
        &collection,
        &datastore,
        &systemstore,
        short_ids,
        show_deleted,
        need_doc_id,
    )
    .await
}

pub(crate) async fn txn_resolve_doc_ids<S: Store + 'static>(
    txn: &LentTxn<S>,
    short_ids: &[u64],
) -> Result<Vec<Option<String>>> {
    let systemstore = (**txn)
        .systemstore()
        .map_err(|e| QueryError::execution(format!("failed to get systemstore: {e}")))?;
    resolve_doc_ids_with_store(&systemstore, short_ids).await
}

pub(crate) async fn txn_index_scan_short_ids<S: Store + 'static>(
    txn: &LentTxn<S>,
    collection_name: &str,
    params: &IndexScanParams,
    limit_hint: Option<usize>,
    lens_store: Option<&Arc<dyn TransformStore>>,
    check_owed: bool,
) -> Result<Vec<u64>> {
    let (collection, datastore, systemstore) =
        get_collection_with_lazy_load(&**txn, collection_name).await?;
    if check_owed {
        let owed = crate::definition::migration::reindex_owed(
            &systemstore,
            &collection.schema().collection_id,
        )
        .await
        .map_err(|e| QueryError::execution(format!("owed reindex read: {e}")))?;
        if owed {
            return Err(QueryError::IndexOwed(collection.schema().name.clone()));
        }
    }
    index_scan_short_ids_with_stores(
        &collection,
        &datastore,
        &systemstore,
        lens_store,
        params,
        limit_hint,
    )
    .await
}
