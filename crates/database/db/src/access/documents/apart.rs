//! Refused blocks kept apart. A peer's block refused for its author's
//! standing in what it pins is kept, since records learnt later can change
//! that standing, but it is no head of its document: nothing this node
//! writes builds on it. One that arrived refused was never a head; one that
//! counted before its records changed stops being one when its document's
//! owed judgement runs, its place in the head set going back to the blocks
//! beneath it. A kept block that counts again becomes a head again, unless a
//! block that is not refused builds on it. Every block kept apart is marked
//! by its document's short ID, so the node sends it to peers with the
//! document as it sends void blocks.

use std::collections::{BTreeMap, BTreeSet};

use cid::Cid;
use defra_core::block::Block;
use relationship_log::Outcome;
use storage::corekv::{IterOptions, Key as _};
use storage::keys::headstore::HeadstorePriorityKey;
use storage::merge::head_set::Write;
use storage::namespace::Namespace;

use super::error::{store, Result};
use super::judge::{records, DocumentJudged};
use super::keys;
use crate::access::relationships::Stores;
use crate::block::heads::document as heads;

/// Mark the block `cid` of the document `doc_short_id` as kept apart.
pub(crate) async fn keep(
    systemstore: &datastore::NamespaceView,
    doc_short_id: u64,
    cid: &Cid,
) -> Result<()> {
    systemstore
        .set(&keys::apart(doc_short_id, cid), &[])
        .await
        .map_err(store)
}

/// The blocks of the document `doc_short_id` kept apart.
pub(crate) async fn kept_apart(
    systemstore: &datastore::NamespaceView,
    doc_short_id: u64,
) -> Result<Vec<Cid>> {
    let prefix = keys::apart_blocks(doc_short_id);
    let options = IterOptions::new()
        .with_prefix(prefix.clone())
        .with_validation(false);
    let mut iter = systemstore.iterator(options).await.map_err(store)?;
    let mut cids = Vec::new();
    while let Some(kv) = iter.next().await.map_err(store)? {
        if let Some(cid) = kv
            .key
            .strip_prefix(prefix.as_slice())
            .and_then(|rest| std::str::from_utf8(rest).ok())
            .and_then(|text| text.parse().ok())
        {
            cids.push(cid);
        }
    }
    Ok(cids)
}

/// A held composite of the document and the field blocks it links.
struct Held {
    composite: Block,
    /// `(field, field block CID, field block)` per link.
    fields: Vec<(String, Cid, Block)>,
}

async fn load(blockstore: &datastore::NamespaceView, cid: &Cid) -> Result<Option<Block>> {
    Ok(blockstore
        .get(&cid.to_bytes())
        .await
        .map_err(store)?
        .and_then(|bytes| Block::from_dag_cbor(&bytes).ok()))
}

/// The document's held composites and their field blocks.
async fn held(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
) -> Result<BTreeMap<Cid, Held>> {
    let mut held = BTreeMap::new();
    for (cid, _) in records(stores, policy_id, doc_id).await? {
        let Some(composite) = load(&stores.blockstore, &cid).await? else {
            continue;
        };
        let mut fields = Vec::new();
        for link in composite.links.iter().flatten() {
            if let Some(field) = load(&stores.blockstore, &link.link).await? {
                fields.push((link.name.clone(), link.link, field));
            }
        }
        held.insert(cid, Held { composite, fields });
    }
    Ok(held)
}

/// What the head set of one document is checked against.
struct Document<'h> {
    held: &'h BTreeMap<Cid, Held>,
    refused: &'h BTreeSet<Cid>,
}

impl Document<'_> {
    /// Whether a held composite that is not refused names `parent`.
    fn built_on(&self, parent: &Cid) -> bool {
        self.held.iter().any(|(cid, held)| {
            !self.refused.contains(cid)
                && held
                    .composite
                    .heads
                    .iter()
                    .flatten()
                    .any(|named| named == parent)
        })
    }

    /// Whether a field block of `field` that a composite not refused links
    /// names `parent`.
    fn field_built_on(&self, field: &str, parent: &Cid) -> bool {
        self.held
            .iter()
            .filter(|(cid, _)| !self.refused.contains(cid))
            .flat_map(|(_, held)| held.fields.iter())
            .any(|(name, _, block)| {
                name == field && block.heads.iter().flatten().any(|named| named == parent)
            })
    }

    /// The field block `cid` of `field`, and whether only refused composites
    /// link it.
    fn field(&self, field: &str, cid: &Cid) -> Option<(&Block, bool)> {
        let mut found = None;
        let mut only_refused = true;
        for (composite, held) in self.held {
            for (name, linked, block) in &held.fields {
                if name == field && linked == cid {
                    found = Some(block);
                    only_refused &= self.refused.contains(composite);
                }
            }
        }
        found.map(|block| (block, only_refused))
    }
}

/// Make the head set of the document `doc_short_id` follow `judged`: a
/// refused head is set apart and the blocks beneath it that nothing else
/// builds on are heads again; a block kept apart that is no longer refused
/// is a head again unless a block that is not refused builds on it.
pub(crate) async fn align(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
    doc_short_id: u64,
    judged: &DocumentJudged,
) -> Result<()> {
    let systemstore = &stores.systemstore;
    let apart = kept_apart(systemstore, doc_short_id).await?;
    let refused: BTreeSet<Cid> = judged
        .judgement
        .blocks
        .iter()
        .filter(|(_, outcome)| matches!(outcome, Outcome::Refused(_)))
        .map(|(cid, _)| *cid)
        .collect();
    if refused.is_empty() && apart.is_empty() {
        return Ok(());
    }
    let headstore = systemstore.sibling(Namespace::Headstore);
    let set = heads::load(&headstore, doc_short_id).await?;
    let held = held(stores, policy_id, doc_id).await?;
    let document = Document {
        held: &held,
        refused: &refused,
    };
    let mut write = Write::default();

    let mut beneath: Vec<Cid> = Vec::new();
    let mut fields_beneath: Vec<(String, Cid)> = Vec::new();
    for cid in &refused {
        let Some(block) = held.get(cid) else {
            continue;
        };
        let name = heads::name("C", cid);
        if !set.is_live(&name) {
            continue;
        }
        write.supersede(&name);
        keep(systemstore, doc_short_id, cid).await?;
        beneath.extend(block.composite.heads.iter().flatten().copied());
        for (field, linked, field_block) in &block.fields {
            let name = heads::name(field, linked);
            if set.is_live(&name) {
                write.supersede(&name);
                fields_beneath.extend(
                    field_block
                        .heads
                        .iter()
                        .flatten()
                        .map(|parent| (field.clone(), *parent)),
                );
            }
        }
    }
    let mut seen = BTreeSet::new();
    while let Some(cid) = beneath.pop() {
        if !seen.insert(cid) {
            continue;
        }
        let Some(block) = held.get(&cid) else {
            continue;
        };
        if refused.contains(&cid) {
            beneath.extend(block.composite.heads.iter().flatten().copied());
        } else if !document.built_on(&cid) {
            write.add(&heads::name("C", &cid), block.composite.delta.priority());
        }
    }
    let mut seen = BTreeSet::new();
    while let Some((field, cid)) = fields_beneath.pop() {
        if !seen.insert((field.clone(), cid)) {
            continue;
        }
        let Some((block, only_refused)) = document.field(&field, &cid) else {
            continue;
        };
        if only_refused {
            fields_beneath.extend(
                block
                    .heads
                    .iter()
                    .flatten()
                    .map(|parent| (field.clone(), *parent)),
            );
        } else if !document.field_built_on(&field, &cid) {
            write.add(&heads::name(&field, &cid), block.delta.priority());
        }
    }

    for cid in &apart {
        if refused.contains(cid) {
            continue;
        }
        systemstore
            .delete(&keys::apart(doc_short_id, cid))
            .await
            .map_err(store)?;
        let Some(block) = held.get(cid) else {
            continue;
        };
        if !matches!(judged.outcome(cid), Some(Outcome::Stored(_))) || document.built_on(cid) {
            continue;
        }
        publish(
            &headstore,
            &set,
            &mut write,
            doc_short_id,
            "C",
            cid,
            &block.composite,
        )
        .await?;
        for (field, linked, field_block) in &block.fields {
            if !document.field_built_on(field, linked) {
                publish(
                    &headstore,
                    &set,
                    &mut write,
                    doc_short_id,
                    field,
                    linked,
                    field_block,
                )
                .await?;
            }
        }
    }
    if !write.is_empty() {
        heads::commit(&headstore, doc_short_id, &write).await?;
    }
    Ok(())
}

/// Make `cid`, a block of `field`, a head of the document, its live parents
/// no longer heads.
async fn publish(
    headstore: &datastore::NamespaceView,
    set: &storage::merge::head_set::Set,
    write: &mut Write,
    doc_short_id: u64,
    field: &str,
    cid: &Cid,
    block: &Block,
) -> Result<()> {
    let priority = block.delta.priority();
    for parent in block.heads.iter().flatten() {
        let name = heads::name(field, parent);
        if set.is_live(&name) {
            write.supersede(&name);
        }
    }
    write.add(&heads::name(field, cid), priority);
    headstore
        .set(
            &HeadstorePriorityKey::new(doc_short_id, priority, *cid).bytes(),
            heads::PUBLISHED,
        )
        .await
        .map_err(store)
}
