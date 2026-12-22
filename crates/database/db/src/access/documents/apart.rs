//! Refused blocks kept apart. A peer's block refused for its author's
//! standing in what it pins is kept, since records learnt later can change
//! that standing, but it is no head of its document: nothing this node
//! writes builds on it. One that arrived refused is never published; when a
//! document holds a refused block, its owed judgement makes its heads the
//! blocks that are not refused with no such block above them, through
//! refused blocks too. So a block that counted before its records changed
//! stops being a head, the blocks beneath it become heads again, a block on
//! a refused block covers what lies beneath that block, and a kept block that
//! counts again is a head again unless something above it counts. Every
//! refused block that is no head is marked by its document's short ID, so the
//! node sends it to peers with the document as it sends void blocks.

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

/// Whether the block `cid` of the document `doc_short_id` is kept apart: it
/// is held, so a peer sending it again adds nothing. Only a change of the
/// policy's records changes its verdict, and each owes the document a
/// judgement.
pub(crate) async fn is_kept_apart(
    systemstore: &datastore::NamespaceView,
    doc_short_id: u64,
    cid: &Cid,
) -> Result<bool> {
    Ok(systemstore
        .get_parts(&keys::apart(doc_short_id, cid), &[])
        .await
        .map_err(store)?
        .is_some())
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
async fn held(stores: &Stores, policy_id: &str, doc_id: &str) -> Result<BTreeMap<Cid, Held>> {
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

/// One DAG of the document's head set: the composites (`C`) or one
/// field's blocks.
#[derive(Default)]
struct Dag {
    /// Each block's priority and parents.
    blocks: BTreeMap<Cid, (u64, Vec<Cid>)>,
    /// The blocks that a block that is not refused holds (a composite that
    /// is not refused, or a field block one links).
    counted: BTreeSet<Cid>,
}

impl Dag {
    fn insert(&mut self, cid: Cid, block: &Block, counted: bool) {
        self.blocks.insert(
            cid,
            (
                block.delta.priority(),
                block.heads.clone().unwrap_or_default(),
            ),
        );
        if counted {
            self.counted.insert(cid);
        }
    }

    /// The blocks that count here with nothing counting above them, through
    /// refused blocks too: what a write builds on.
    fn heads(&self) -> BTreeSet<Cid> {
        let mut covered = BTreeSet::new();
        let mut stack: Vec<Cid> = self
            .counted
            .iter()
            .flat_map(|cid| self.blocks[cid].1.iter().copied())
            .collect();
        while let Some(cid) = stack.pop() {
            if covered.insert(cid) {
                if let Some((_, parents)) = self.blocks.get(&cid) {
                    stack.extend(parents.iter().copied());
                }
            }
        }
        // A refused block passes coverage down only from a counted block
        // above it, which the walk from the counted blocks already gives.
        self.counted
            .iter()
            .filter(|cid| !covered.contains(*cid))
            .copied()
            .collect()
    }

    /// Whether some block of this DAG is held by refused blocks only.
    fn touched(&self) -> bool {
        self.blocks.len() != self.counted.len()
    }
}

/// Make the head set of the document `doc_short_id` follow `judged`, when a
/// block of it is refused or kept apart: the heads of the composites, and of
/// each field a refused block writes, are the blocks that are not refused
/// with no such block above them. A refused head is set apart.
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
    for cid in apart.iter().filter(|cid| !refused.contains(*cid)) {
        systemstore
            .delete(&keys::apart(doc_short_id, cid))
            .await
            .map_err(store)?;
    }
    if refused.is_empty() && apart.is_empty() {
        return Ok(());
    }
    let held = held(stores, policy_id, doc_id).await?;
    // A block kept apart that counts again was never a head of the fields
    // it writes either: those fields follow it too.
    let returning: BTreeSet<String> = apart
        .iter()
        .filter(|cid| !refused.contains(*cid))
        .filter_map(|cid| held.get(cid))
        .flat_map(|block| block.fields.iter().map(|(field, _, _)| field.clone()))
        .collect();
    let mut dags: BTreeMap<String, Dag> = BTreeMap::new();
    for (cid, block) in &held {
        let counted = !refused.contains(cid);
        dags.entry("C".to_owned())
            .or_default()
            .insert(*cid, &block.composite, counted);
        for (field, linked, field_block) in &block.fields {
            if field == defra_core::block::IMMUTABLE_LINK_NAME {
                continue;
            }
            let dag = dags.entry(field.clone()).or_default();
            let counted = counted || dag.counted.contains(linked);
            dag.insert(*linked, field_block, counted);
        }
    }
    let headstore = systemstore.sibling(Namespace::Headstore);
    let set = heads::load(&headstore, doc_short_id).await?;
    let mut write = Write::default();
    for (field, dag) in &dags {
        if field != "C" && !dag.touched() && !returning.contains(field) {
            continue;
        }
        let wanted = dag.heads();
        for (cid, (priority, _)) in &dag.blocks {
            let name = heads::name(field, cid);
            match (set.is_live(&name), wanted.contains(cid)) {
                (true, false) => {
                    write.supersede(&name);
                    if field == "C" && refused.contains(cid) {
                        keep(systemstore, doc_short_id, cid).await?;
                    }
                }
                (false, true) => {
                    write.add(&name, *priority);
                    headstore
                        .set(
                            &HeadstorePriorityKey::new(doc_short_id, *priority, *cid).bytes(),
                            heads::PUBLISHED,
                        )
                        .await
                        .map_err(store)?;
                }
                _ => {}
            }
        }
    }
    if !write.is_empty() {
        heads::commit(&headstore, doc_short_id, &write).await?;
    }
    Ok(())
}
