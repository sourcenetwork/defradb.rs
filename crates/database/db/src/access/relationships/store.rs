//! Where a policy's operations live: their blocks in the blockstore
//! (content-addressed puts), an index entry per held operation, the log's
//! heads as one head set, and the operations still waiting for their past.
//! Every read here is unvalidated: an operation is never changed or removed,
//! and what a judge decides from them is protected by the withdrawal key.

use cid::Cid;
use datastore::NamespaceView;
use storage::corekv::IterOptions;
use storage::merge::head_set::Write;
use storage::namespace::Namespace;

use super::error::{store, Result};
use super::held_heads;
use super::intake::OperationBlocks;
use super::{keys, HeldOperation};

/// The views of one transaction a relationship collection uses.
#[derive(Clone)]
pub(crate) struct Stores {
    pub(crate) systemstore: NamespaceView,
    pub(crate) blockstore: NamespaceView,
    pub(crate) acpstore: NamespaceView,
}

impl Stores {
    /// The views of the transaction `systemstore` belongs to.
    pub(crate) fn of(systemstore: &NamespaceView) -> Self {
        Self {
            systemstore: systemstore.clone(),
            blockstore: systemstore.sibling(Namespace::Blockstore),
            acpstore: systemstore.sibling(Namespace::Acpstore),
        }
    }
}

async fn scan(view: &NamespaceView, prefix: Vec<u8>) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let options = IterOptions::new()
        .with_prefix(prefix)
        .with_validation(false);
    let mut iter = view.iterator(options).await.map_err(store)?;
    let mut entries = Vec::new();
    while let Some(kv) = iter.next().await.map_err(store)? {
        entries.push((kv.key.to_vec(), kv.value.to_vec()));
    }
    Ok(entries)
}

/// Every operation of `policy_id` the node holds, refused ones included.
pub(super) async fn held(stores: &Stores, policy_id: &str) -> Result<Vec<(Cid, HeldOperation)>> {
    let prefix = keys::operations(policy_id);
    let mut held = Vec::new();
    for (key, value) in scan(&stores.systemstore, prefix.clone()).await? {
        let text = String::from_utf8_lossy(&key[prefix.len()..]).into_owned();
        let Ok(cid) = text.parse::<Cid>() else {
            continue;
        };
        held.push((cid, HeldOperation::decode(policy_id, &value)?));
    }
    Ok(held)
}

/// The operation `cid` of `policy_id`, when the node holds it.
pub(super) async fn held_one(
    stores: &Stores,
    policy_id: &str,
    cid: &Cid,
) -> Result<Option<HeldOperation>> {
    let value = stores
        .systemstore
        .get_parts(&keys::operation(policy_id, cid), &[])
        .await
        .map_err(store)?;
    value
        .map(|bytes| HeldOperation::decode(policy_id, &bytes))
        .transpose()
}

/// One part of the held operation `cid` of `policy_id`, decoded alone.
async fn held_part<T>(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<Option<T>>
where
    T: serde::de::DeserializeOwned,
{
    let Some(bytes) = stores
        .systemstore
        .get_parts(&keys::operation(policy_id, cid), &[])
        .await
        .map_err(store)?
    else {
        return Ok(None);
    };
    serde_ipld_dagcbor::from_slice(&bytes)
        .map(Some)
        .map_err(|e| super::RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: format!("a held operation does not decode: {e}"),
        })
}

/// The height of the held operation `cid`, when the node holds it.
pub(super) async fn held_height(
    stores: &Stores,
    policy_id: &str,
    cid: &Cid,
) -> Result<Option<u64>> {
    Ok(held_part::<super::held::Height>(stores, policy_id, cid)
        .await?
        .map(|part| part.height))
}

/// Whether the node holds the operation `cid` of `policy_id`, read without
/// decoding it.
pub(super) async fn holds(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<bool> {
    Ok(stores
        .systemstore
        .get_parts(&keys::operation(policy_id, cid), &[])
        .await
        .map_err(store)?
        .is_some())
}

/// The heads of `policy_id`'s log, in CID order.
pub(crate) async fn heads(stores: &Stores, policy_id: &str) -> Result<Vec<Cid>> {
    if let Some(heads) = held_heads::read(&stores.systemstore, policy_id) {
        return Ok(heads);
    }
    let set = crate::block::heads::read_set(&stores.systemstore, &keys::heads(policy_id))
        .await
        .map_err(store)?;
    let mut heads: Vec<Cid> = set
        .live()
        .filter_map(|(name, _)| Cid::try_from(name).ok())
        .collect();
    heads.sort();
    held_heads::keep(&stores.systemstore, policy_id, heads.clone());
    Ok(heads)
}

/// The heads an operation or block written now names as its parents or
/// pins: the log's heads, a refused operation among them replaced by its
/// parents, since a node does not build on what it refuses. A refused
/// operation stays held and usable as a parent by others. Unless the write
/// is itself `attested`, an attested operation is passed over the same way:
/// peers refuse it, so a signed write built on it would wait on them forever.
pub(crate) async fn writing_heads(
    stores: &Stores,
    policy_id: &str,
    attested: bool,
) -> Result<Vec<Cid>> {
    let mut pending = heads(stores, policy_id).await?;
    let mut chosen = std::collections::BTreeSet::new();
    let mut seen = std::collections::BTreeSet::new();
    while let Some(cid) = pending.pop() {
        if !seen.insert(cid) {
            continue;
        }
        let refused = is_refused(stores, policy_id, &cid).await?;
        let attesting = !attested && is_attested(stores, policy_id, &cid).await?;
        if !(refused || attesting) {
            chosen.insert(cid);
            continue;
        }
        if let Some(held) = held_one(stores, policy_id, &cid).await? {
            pending.extend(held.parents);
        }
    }
    Ok(chosen.into_iter().collect())
}

/// The operations a document block written now on the composite blocks
/// `parents` pins: [`writing_heads`], so that it never pins less than a
/// parent did (`defra.acp.documents.pin_covers_parents`). The attested
/// operations are kept when the write is `attested`, and also when a parent
/// is an attested block or pins an attested operation: peers refuse such a
/// parent, so leaving them out would only shrink the pin below it. Every
/// refused operation a parent pins is pinned too, since the heads pass over
/// refused operations. A parent the node does not hold adds nothing.
pub(crate) async fn pinning_heads(
    stores: &Stores,
    policy_id: &str,
    attested: bool,
    parents: &[Cid],
) -> Result<Vec<Cid>> {
    let mut keep_attested = attested;
    let mut refused = std::collections::BTreeSet::new();
    for parent in parents {
        let Some(bytes) = stores
            .blockstore
            .get(&parent.to_bytes())
            .await
            .map_err(store)?
        else {
            continue;
        };
        let Ok(block) = defra_core::block::Block::from_dag_cbor(&bytes) else {
            continue;
        };
        keep_attested |= block.attested.is_some();
        for text in block.pin.iter().flatten() {
            let Ok(op) = text.parse::<Cid>() else {
                continue;
            };
            if is_refused(stores, policy_id, &op).await? {
                refused.insert(op);
            } else if !keep_attested {
                keep_attested = is_attested(stores, policy_id, &op).await?;
            }
        }
    }
    let mut heads: std::collections::BTreeSet<Cid> =
        writing_heads(stores, policy_id, keep_attested)
            .await?
            .into_iter()
            .collect();
    heads.extend(refused);
    Ok(heads.into_iter().collect())
}

async fn is_refused(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<bool> {
    Ok(stores
        .systemstore
        .get_parts(&keys::refused(policy_id, cid), &[])
        .await
        .map_err(store)?
        .is_some())
}

/// Whether the held operation `cid` was signed by a node for its author.
async fn is_attested(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<bool> {
    Ok(held_part::<super::held::Authorship>(stores, policy_id, cid)
        .await?
        .is_some_and(|held| held.signer != held.author))
}

/// The creator `object` is bound to, when it is.
pub(super) async fn creator_of(
    stores: &Stores,
    policy_id: &str,
    object: &str,
) -> Result<Option<String>> {
    Ok(stores
        .systemstore
        .get_parts(&keys::creator(policy_id, object), &[])
        .await
        .map_err(store)?
        .map(|value| String::from_utf8_lossy(&value).into_owned()))
}

/// Store a held operation: its blocks, its index entry, and, unless it is
/// refused, a head in place of its parents. Nothing here conflicts: blocks
/// are content-addressed, the index entry is a blind put of an immutable
/// value, and the head set takes a blind merge.
pub(super) async fn put(
    stores: &Stores,
    policy_id: &str,
    cid: &Cid,
    blocks: &OperationBlocks,
    held: &HeldOperation,
    head: bool,
) -> Result<()> {
    stores
        .blockstore
        .set(&cid.to_bytes(), &blocks.block)
        .await
        .map_err(store)?;
    stores
        .blockstore
        .set(&held.document.to_bytes(), &blocks.document)
        .await
        .map_err(store)?;
    stores
        .systemstore
        .set(&keys::operation(policy_id, cid), &held.encode()?)
        .await
        .map_err(store)?;
    let mut write = Write::default();
    if head {
        write.add(&cid.to_bytes(), held.height);
    }
    for parent in &held.parents {
        write.supersede(&parent.to_bytes());
    }
    crate::block::heads::merge_set(&stores.systemstore, &keys::heads(policy_id), &write).await?;
    held_heads::wrote(&stores.systemstore, policy_id, cid, &held.parents, head);
    Ok(())
}

/// Mark the held operation `cid` refused, or no longer refused.
pub(super) async fn mark_refused(
    stores: &Stores,
    policy_id: &str,
    cid: &Cid,
    refused: bool,
) -> Result<()> {
    let key = keys::refused(policy_id, cid);
    if refused {
        stores.systemstore.set(&key, &[]).await.map_err(store)
    } else {
        stores.systemstore.delete(&key).await.map_err(store)
    }
}

/// The held operations marked refused.
pub(super) async fn refused(stores: &Stores, policy_id: &str) -> Result<Vec<Cid>> {
    let prefix = keys::refusals(policy_id);
    Ok(scan(&stores.systemstore, prefix.clone())
        .await?
        .into_iter()
        .filter_map(|(key, _)| String::from_utf8_lossy(&key[prefix.len()..]).parse().ok())
        .collect())
}

/// Keep an operation whose causal past is not all held: its blocks, and a
/// note that it waits.
pub(super) async fn put_waiting(
    stores: &Stores,
    policy_id: &str,
    cid: &Cid,
    document: &Cid,
    blocks: &OperationBlocks,
) -> Result<()> {
    stores
        .blockstore
        .set(&cid.to_bytes(), &blocks.block)
        .await
        .map_err(store)?;
    stores
        .blockstore
        .set(&document.to_bytes(), &blocks.document)
        .await
        .map_err(store)?;
    stores
        .systemstore
        .set(
            &keys::waits(policy_id, cid),
            document.to_string().as_bytes(),
        )
        .await
        .map_err(store)
}

/// Every waiting operation of `policy_id`, with its blocks.
pub(super) async fn waiting(
    stores: &Stores,
    policy_id: &str,
) -> Result<Vec<(Cid, OperationBlocks)>> {
    let prefix = keys::waiting(policy_id);
    let mut waiting = Vec::new();
    for (key, value) in scan(&stores.systemstore, prefix.clone()).await? {
        let (Ok(cid), Ok(document)) = (
            String::from_utf8_lossy(&key[prefix.len()..]).parse::<Cid>(),
            String::from_utf8_lossy(&value).parse::<Cid>(),
        ) else {
            continue;
        };
        let block = stores
            .blockstore
            .get(&cid.to_bytes())
            .await
            .map_err(store)?;
        let document = stores
            .blockstore
            .get(&document.to_bytes())
            .await
            .map_err(store)?;
        if let (Some(block), Some(document)) = (block, document) {
            waiting.push((
                cid,
                OperationBlocks {
                    block: block.to_vec(),
                    document: document.to_vec(),
                },
            ));
        }
    }
    Ok(waiting)
}

pub(super) async fn release(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<()> {
    stores
        .systemstore
        .delete(&keys::waits(policy_id, cid))
        .await
        .map_err(store)
}

/// [`release`] `cid` when it waits. A delete of a key that is not there still
/// leaves a tombstone, and the scan of what waits walks every one of them, so
/// an operation that never waited deletes nothing. The read decides only
/// whether to delete: a waiting entry a concurrent transaction adds for an
/// operation held here is released by the next [`waiting`] pass.
pub(super) async fn release_if_waiting(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<()> {
    let key = keys::waits(policy_id, cid);
    let waits = stores
        .systemstore
        .get_parts(&key, &[])
        .await
        .map_err(store)?
        .is_some();
    if waits {
        stores.systemstore.delete(&key).await.map_err(store)?;
    }
    Ok(())
}

/// Bind `object` to `creator`, as the document's first block does.
pub(crate) async fn bind_creator(
    stores: &Stores,
    policy_id: &str,
    object: &str,
    creator: &str,
) -> Result<()> {
    stores
        .systemstore
        .set(&keys::creator(policy_id, object), creator.as_bytes())
        .await
        .map_err(store)
}

/// Every object of `policy_id` bound to its creator.
pub(super) async fn creators(stores: &Stores, policy_id: &str) -> Result<Vec<(String, String)>> {
    Ok(scan(&stores.systemstore, keys::creators(policy_id))
        .await?
        .into_iter()
        .filter_map(|(key, value)| {
            let object = keys::creator_object(policy_id, &key)?;
            Some((
                String::from_utf8_lossy(object).into_owned(),
                String::from_utf8_lossy(&value).into_owned(),
            ))
        })
        .collect())
}

/// Read the withdrawal key validated, so a judge that commits after a
/// revocation or a bump it did not see aborts and judges again.
pub(super) async fn watch_withdrawals(stores: &Stores, policy_id: &str) -> Result<()> {
    stores
        .systemstore
        .get(&keys::withdrawals(policy_id))
        .await
        .map_err(store)?;
    Ok(())
}

/// Record that `cid` withdraws, and read every held operation validated: a
/// withdrawal must see every operation judged beside it, so one stored
/// meanwhile aborts it.
pub(super) async fn withdraw(stores: &Stores, policy_id: &str, cid: &Cid) -> Result<()> {
    stores
        .systemstore
        .set(&keys::withdrawals(policy_id), cid.to_string().as_bytes())
        .await
        .map_err(store)?;
    let options = IterOptions::new()
        .with_prefix(keys::operations(policy_id))
        .with_keys_only(true)
        .with_validation(true);
    let mut iter = stores.systemstore.iterator(options).await.map_err(store)?;
    while iter.next().await.map_err(store)?.is_some() {}
    Ok(())
}
