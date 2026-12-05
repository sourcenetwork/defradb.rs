use bytes::Bytes;
use rapidhash::{HashSetExt, RapidHashSet};
use std::str::FromStr;

use cid::Cid;
use storage::corekv::{IterOptions, Reader};
use storage::keys::headstore::{HeadstoreDocKey, HeadstorePriorityKey};

pub async fn load_push_dag_blocks<R, E>(
    block_reader: &R,
    enc_reader: &E,
    root_cid: Cid,
    root_data: Bytes,
) -> Vec<(Cid, Bytes)>
where
    R: Reader + ?Sized,
    E: Reader + ?Sized,
{
    let mut ordered = Vec::new();
    let mut visited = RapidHashSet::new();
    let mut stack = vec![(root_cid, root_data, false)];

    while let Some((cid, data, expanded)) = stack.pop() {
        if expanded {
            ordered.push((cid, data));
            continue;
        }

        if !visited.insert(cid) {
            continue;
        }

        let linked_cids = extract_block_links(&data);
        stack.push((cid, data, true));

        for linked_cid in linked_cids.into_iter().rev() {
            match block_reader.get(&linked_cid.to_bytes()).await {
                Ok(Some(linked_data)) => stack.push((linked_cid, linked_data, false)),
                Ok(None) => match enc_reader.get(&linked_cid.to_bytes()).await {
                    Ok(Some(linked_data)) => stack.push((linked_cid, linked_data, false)),
                    Ok(None) => {
                        tracing::warn!(
                            root_cid = %root_cid,
                            missing_cid = %linked_cid,
                            "Replay DAG block missing from local blockstore and encstore"
                        );
                    }
                    Err(error) => {
                        tracing::warn!(
                            root_cid = %root_cid,
                            missing_cid = %linked_cid,
                            error = %error,
                            "Failed to load replay DAG block from local encstore"
                        );
                    }
                },
                Err(error) => {
                    tracing::warn!(
                        root_cid = %root_cid,
                        missing_cid = %linked_cid,
                        error = %error,
                        "Failed to load replay DAG block from local blockstore"
                    );
                }
            }
        }
    }

    ordered
}

pub async fn load_latest_composite_head_cids<R, B>(
    head_reader: &R,
    block_reader: &B,
    doc_short_id: u64,
) -> Vec<Cid>
where
    R: Reader + ?Sized,
    B: Reader + ?Sized,
{
    let mut cids = Vec::new();

    // The composite head keyspace is the authoritative current frontier. A
    // document may have concurrent sibling heads with different priorities;
    // collapsing this set to the maximum priority loses an obligation when a
    // marker retry is the sender's only durable source of truth. This matches
    // Go's getHeadsForDocShortID path.
    let head_prefix = HeadstoreDocKey::field_prefix(doc_short_id, "C");
    let head_prefix_len = head_prefix.len();
    if let Ok(mut iter) = crate::block::heads::document::iterator(
        head_reader,
        IterOptions::new().with_prefix(head_prefix),
    )
    .await
    {
        while let Ok(Some(pair)) = iter.next().await {
            let cid_str = String::from_utf8_lossy(&pair.key[head_prefix_len..]);
            let Ok(cid) = Cid::from_str(&cid_str) else {
                continue;
            };
            let Ok(Some(block_bytes)) = block_reader.get(&cid.to_bytes()).await else {
                continue;
            };
            let Ok(block) = defra_core::Block::from_dag_cbor(&block_bytes) else {
                continue;
            };
            if matches!(block.delta, defra_core::CrdtDelta::Composite(_)) {
                cids.push(cid);
            }
        }
        let _ = iter.close().await;
    }

    if !cids.is_empty() {
        return cids;
    }

    // Recovery fallback for stores whose authoritative head entries are
    // absent but whose commit-priority index is intact. The index includes
    // history, so only its highest composite priority is current in this mode.
    let mut max_priority: Option<u64> = None;

    if let Ok(mut iter) = head_reader
        .iterator(
            IterOptions::new().with_prefix(HeadstorePriorityKey::document_prefix(doc_short_id)),
        )
        .await
    {
        let cid_offset = HeadstorePriorityKey::cid_offset(doc_short_id);
        while let Ok(Some(pair)) = iter.next().await {
            let cid_bytes = match pair.key.get(cid_offset..) {
                Some(bytes) => bytes,
                None => continue,
            };
            let Ok(cid) = Cid::try_from(cid_bytes) else {
                continue;
            };
            let Ok(Some(block_bytes)) = block_reader.get(&cid.to_bytes()).await else {
                continue;
            };
            let Ok(block) = defra_core::Block::from_dag_cbor(&block_bytes) else {
                continue;
            };
            if !matches!(block.delta, defra_core::CrdtDelta::Composite(_)) {
                continue;
            }

            let priority = block.delta.priority();
            match max_priority {
                Some(current) if priority < current => {}
                Some(current) if priority == current => cids.push(cid),
                _ => {
                    max_priority = Some(priority);
                    cids.clear();
                    cids.push(cid);
                }
            }
        }
        let _ = iter.close().await;
    }

    cids
}

pub(crate) async fn load_collection_head_cids<R>(
    head_reader: &R,
    collection_short_id: u32,
) -> Result<Vec<Cid>, String>
where
    R: Reader + ?Sized,
{
    let found = crate::block::heads::live_collection_heads(head_reader, collection_short_id)
        .await
        .map_err(|error| {
            let error = crate::error::storage_detail(&error);
            format!("failed to read collection heads: {error}")
        })?;
    Ok(found.live)
}

pub(crate) async fn resolve_collection_id_for_doc<S>(
    db: &crate::DB<S>,
    doc_id: &str,
) -> Result<Option<String>, String>
where
    S: storage::corekv::Store,
{
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| format!("document scope lookup txn: {error}"))?;
    let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
    let Some(doc_ref) = crate::docid::map::get_doc_ref(&systemstore, doc_id)
        .await
        .map_err(|error| format!("document scope lookup: {error}"))?
    else {
        return Ok(None);
    };
    for name in db.list_collections().map_err(|error| error.to_string())? {
        let Some(collection) = db
            .get_collection(&name)
            .map_err(|error| error.to_string())?
        else {
            continue;
        };
        // Collections are loaded with their persisted root IDs. Avoid one
        // systemstore round-trip per collection for every dirty document.
        if collection.resolved_root_id() == doc_ref.collection_short_id {
            return Ok(Some(collection.collection_id().to_string()));
        }
    }
    Ok(None)
}

pub async fn complete_document_retry_if_current<S>(
    db: &crate::DB<S>,
    peer_id: &str,
    doc_id: &str,
    collection_id: &str,
    doc_short_id: u64,
    attempted_heads: &[Cid],
    marker_generation: u64,
) -> crate::Result<()>
where
    S: storage::corekv::Store,
{
    let peerstore = db.peerstore();
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| format!("head verification transaction: {error}"))?;
    let heads = txn.headstore().map_err(|error| error.to_string())?;
    let blocks = txn.blockstore().map_err(|error| error.to_string())?;
    let mut current_heads = load_latest_composite_head_cids(&heads, &blocks, doc_short_id).await;
    current_heads.sort_unstable();
    if current_heads != attempted_heads {
        return Err(crate::Error::Other(
            "document heads changed during retry; retaining dirty marker".to_string(),
        ));
    }
    Ok(peerstore
        .complete_retry_scope(
            peer_id,
            doc_id,
            collection_id,
            false,
            marker_generation,
            &attempted_heads
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        )
        .await
        .map_err(|error| format!("failed to clear current document retry marker: {error}"))?
        .then_some(())
        .ok_or_else(|| {
            String::from("document retry marker changed during replay; retaining dirty marker")
        })?)
}

pub(crate) async fn complete_document_retry_if_absent<S>(
    db: &crate::DB<S>,
    peer_id: &str,
    doc_id: &str,
    collection_id: &str,
    marker_generation: u64,
) -> Result<(), String>
where
    S: storage::corekv::Store,
{
    let peerstore = db.peerstore();
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| format!("document absence verification transaction: {error}"))?;
    let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
    if crate::docid::map::get_doc_ref(&systemstore, doc_id)
        .await
        .map_err(|error| format!("document absence verification: {error}"))?
        .is_some()
    {
        return Err("document appeared during retry; retaining dirty marker".to_string());
    }
    peerstore
        .complete_retry_scope(
            peer_id,
            doc_id,
            collection_id,
            false,
            marker_generation,
            &[],
        )
        .await
        .map_err(|error| format!("failed to clear absent document retry marker: {error}"))?
        .then_some(())
        .ok_or_else(|| {
            String::from("document retry marker changed during replay; retaining dirty marker")
        })
}

pub(crate) async fn complete_collection_retry_if_current<S>(
    db: &crate::DB<S>,
    peer_id: &str,
    collection_id: &str,
    attempted_heads: &[Cid],
    marker_generation: u64,
) -> Result<(), String>
where
    S: storage::corekv::Store,
{
    let peerstore = db.peerstore();
    let txn = db
        .new_txn(true)
        .await
        .map_err(|error| format!("collection head verification transaction: {error}"))?;
    let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
    let headstore = txn.headstore().map_err(|error| error.to_string())?;
    let short_id =
        crate::collection::require_persisted_collection_short_id(&systemstore, collection_id)
            .await
            .map_err(|error| format!("collection retry verification short id: {error}"))?;
    let mut current_heads = load_collection_head_cids(&headstore, short_id).await?;
    current_heads.sort_unstable();
    if current_heads != attempted_heads {
        return Err("collection heads changed during retry; retaining dirty marker".to_string());
    }
    peerstore
        .complete_retry_scope(
            peer_id,
            "",
            collection_id,
            true,
            marker_generation,
            &attempted_heads
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>(),
        )
        .await
        .map_err(|error| format!("failed to clear current collection retry marker: {error}"))?
        .then_some(())
        .ok_or_else(|| {
            "collection retry marker changed during replay; retaining dirty marker".into()
        })
}

fn extract_block_links(block_data: &[u8]) -> Vec<Cid> {
    let Some(block) = defra_core::Block::from_dag_cbor(block_data).ok() else {
        return Vec::new();
    };
    let mut links = defra_core::collect_block_links(&block).unwrap_or_default();
    // Drop the encryption-metadata link. The encryption block holds the
    // plaintext DEK and is gated by the KMS access policy (NacDacPolicy):
    // it must travel ONLY over the KMS `encryption` topic (ECIES-wrapped,
    // permission-checked), never bundled into a replication pushlog. Walking
    // it here would copy the DEK to a peer that has no DAC permission,
    // bypassing the dual-gate (issue #976). Mirrors the block-sync link
    // walker in crates/database/p2p/src/sync/manager/links.rs.
    if let Some(enc_cid) = block.encryption {
        links.retain(|cid| *cid != enc_cid);
    }
    links
}
