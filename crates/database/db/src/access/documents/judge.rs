//! Judging every stored block of one document against its policy's log, in
//! the transaction that stores a block or that the log's change owes, and
//! keeping each block's verdict.

use std::collections::BTreeSet;

use cid::Cid;
use relationship_log::{DocBlock, Document, DocumentJudgement, Outcome};
use storage::corekv::IterOptions;

use super::error::{store, Result};
use super::keys;
use super::record::BlockRecord;
use crate::access::relationships::{current, Stores};
use crate::collection::identity::AcpDomain;

/// What judging a document found.
pub(crate) struct DocumentJudged {
    pub(crate) judgement: DocumentJudgement<AcpDomain>,
    /// The blocks whose data counted before, as the kept verdicts said.
    pub(crate) before: BTreeSet<Cid>,
    /// The blocks whose data counts now.
    pub(crate) after: BTreeSet<Cid>,
    /// Whether a block left waiting, or the blocks that count changed: what
    /// waits on the document (blocks built on its first block, its chunks,
    /// which wait for it to count and for their signer to write it) may now
    /// be judged.
    pub(crate) released: bool,
    /// The blocks judged before that became refused, or stopped being
    /// refused: the document's heads follow them once its owed judgement
    /// runs.
    pub(crate) refusals_changed: Vec<Cid>,
}

impl DocumentJudged {
    /// Whether the blocks that count changed.
    pub(crate) fn changed(&self) -> bool {
        self.before != self.after
    }

    pub(crate) fn outcome(&self, cid: &Cid) -> Option<&Outcome<AcpDomain>> {
        self.judgement.blocks.get(cid)
    }
}

async fn scan(stores: &Stores, prefix: Vec<u8>) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
    let options = IterOptions::new()
        .with_prefix(prefix)
        .with_validation(false);
    let mut iter = stores.systemstore.iterator(options).await.map_err(store)?;
    let mut entries = Vec::new();
    while let Some(kv) = iter.next().await.map_err(store)? {
        entries.push((kv.key.to_vec(), kv.value.to_vec()));
    }
    Ok(entries)
}

fn cid_after(prefix: &[u8], key: &[u8]) -> Option<Cid> {
    String::from_utf8_lossy(key.strip_prefix(prefix)?)
        .parse()
        .ok()
}

/// Every block record of `doc_id`.
pub(crate) async fn records(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
) -> Result<Vec<(Cid, BlockRecord)>> {
    let prefix = keys::blocks(policy_id, doc_id);
    let mut records = Vec::new();
    for (key, value) in scan(stores, prefix.clone()).await? {
        if let Some(cid) = cid_after(&prefix, &key) {
            records.push((cid, BlockRecord::decode(&value)?));
        }
    }
    Ok(records)
}

const VALID: &[u8] = b"v";
const VOID: &[u8] = b"x";
const WAITING: &[u8] = b"w";
const REFUSED: &[u8] = b"r";

fn verdict_bytes(outcome: &Outcome<AcpDomain>) -> Vec<u8> {
    match outcome {
        Outcome::Stored(verdict) => {
            let mut bytes = if verdict.valid { VALID } else { VOID }.to_vec();
            if verdict.stamp {
                bytes.push(b's');
            }
            bytes
        }
        Outcome::Waiting(_) => WAITING.to_vec(),
        Outcome::Refused(_) => REFUSED.to_vec(),
    }
}

/// A kept verdict in words: its state (`valid`, `void`, `waiting` or
/// `refused`), and whether it keeps the block as a stamp that counts.
pub(crate) fn kept_words(verdict: &[u8]) -> (&'static str, bool) {
    let state = if verdict.starts_with(VALID) {
        "valid"
    } else if verdict.starts_with(VOID) {
        "void"
    } else if verdict.starts_with(WAITING) {
        "waiting"
    } else {
        "refused"
    };
    (state, verdict.ends_with(b"s"))
}

/// Whether a kept verdict says the block is refused, kept apart.
pub(crate) fn refused(verdict: &[u8]) -> bool {
    verdict.starts_with(REFUSED)
}

/// The blocks of `doc_id` kept as valid.
pub(crate) async fn valid_blocks(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
) -> Result<BTreeSet<Cid>> {
    let prefix = keys::verdicts(policy_id, doc_id);
    Ok(scan(stores, prefix.clone())
        .await?
        .into_iter()
        .filter(|(_, value)| value.starts_with(VALID))
        .filter_map(|(key, _)| cid_after(&prefix, &key))
        .collect())
}

/// The kept verdict of the block `cid`: `None` when it has none.
pub(crate) async fn kept(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
    cid: &Cid,
) -> Result<Option<Vec<u8>>> {
    Ok(stores
        .systemstore
        .get_parts(&keys::verdict(policy_id, doc_id, cid), &[])
        .await
        .map_err(store)?
        .map(|bytes| bytes.to_vec()))
}

/// Whether a kept verdict leaves the block in the document's history: its
/// data counts, or it is a stamp that counts.
fn shown(verdict: &[u8]) -> bool {
    counts(verdict) || verdict.ends_with(b"s")
}

/// Whether a kept verdict counts the block's data.
pub(crate) fn counts(verdict: &[u8]) -> bool {
    verdict.starts_with(VALID)
}

/// What the rules say of every stored block of `doc_id` against the log of
/// `policy_id`, with the judged log and the records judged. A first block
/// whose create the log does not hold yet waits on itself. Writes nothing.
pub(crate) async fn judgement_of(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
) -> Result<(
    DocumentJudgement<AcpDomain>,
    std::sync::Arc<crate::access::relationships::Cached>,
    Vec<(Cid, BlockRecord)>,
)> {
    // The records first: the judged log is held only while it is read.
    let records = records(stores, policy_id, doc_id).await?;
    let cached = current(stores, policy_id).await?;
    let state = &cached.state;
    let mut blocks = Vec::with_capacity(records.len());
    let mut unpinned = Vec::new();
    for (cid, record) in &records {
        let pin = if record.first {
            state.creates_by(&doc_id.to_owned(), &record.author)
        } else {
            record.pin.clone()
        };
        if record.first && pin.is_empty() {
            unpinned.push(*cid);
            continue;
        }
        blocks.push(DocBlock {
            id: *cid,
            author: record.author.clone(),
            parents: record.parents.clone(),
            pin,
            delete: record.delete,
        });
    }
    let mut judgement = state
        .judge_document(&Document {
            object: doc_id.to_owned(),
            blocks,
        })
        .map_err(|e| crate::access::relationships::RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: e.to_string(),
        })?;
    for cid in unpinned {
        judgement
            .blocks
            .insert(cid, Outcome::Waiting(relationship_log::Wait::Block(cid)));
    }
    Ok((judgement, cached, records))
}

/// Judge every block of `doc_id` against the log of `policy_id` and keep the
/// verdicts. A first block whose create the log does not hold yet is left
/// out, so it and what builds on it wait.
pub(crate) async fn judge_document(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
) -> Result<DocumentJudged> {
    let (judgement, _, _) = judgement_of(stores, policy_id, doc_id).await?;
    let before = valid_blocks(stores, policy_id, doc_id).await?;
    let mut left_waiting = false;
    let mut refusals_changed = Vec::new();
    for (cid, outcome) in &judgement.blocks {
        let wanted = verdict_bytes(outcome);
        let had = kept(stores, policy_id, doc_id, cid).await?;
        if had.as_deref() != Some(wanted.as_slice()) {
            left_waiting |= had.as_deref().is_some_and(|had| had.starts_with(WAITING));
            if had
                .as_deref()
                .is_some_and(|had| refused(had) != refused(&wanted))
            {
                refusals_changed.push(*cid);
            }
            stores
                .systemstore
                .set(&keys::verdict(policy_id, doc_id, cid), &wanted)
                .await
                .map_err(store)?;
            if had.as_deref().map(shown) != Some(shown(&wanted)) {
                mark_void(stores, doc_id, cid, !shown(&wanted)).await?;
            }
        }
    }
    let after: BTreeSet<Cid> = judgement.valid().copied().collect();
    let released = left_waiting || before != after;
    Ok(DocumentJudged {
        judgement,
        before,
        after,
        released,
        refusals_changed,
    })
}

/// Mark the composite `cid` of `doc_id` and the field blocks it links as
/// not counting, or as counting again.
async fn mark_void(stores: &Stores, doc_id: &str, cid: &Cid, void: bool) -> Result<()> {
    let mut cids = vec![*cid];
    if let Some(bytes) = stores
        .blockstore
        .get(&cid.to_bytes())
        .await
        .map_err(store)?
    {
        if let Ok(block) = defra_core::block::Block::from_dag_cbor(&bytes) {
            cids.extend(block.links.iter().flatten().map(|link| link.link));
        }
    }
    for one in cids {
        let key = keys::void(doc_id, &one);
        if void {
            stores.systemstore.set(&key, &[]).await.map_err(store)?;
        } else {
            stores.systemstore.delete(&key).await.map_err(store)?;
        }
    }
    Ok(())
}

/// Whether the block `cid` of `doc_id` does not count.
pub(crate) async fn is_void(
    systemstore: &datastore::NamespaceView,
    doc_id: &str,
    cid: &Cid,
) -> Result<bool> {
    Ok(systemstore
        .get_parts(&keys::void(doc_id, cid), &[])
        .await
        .map_err(store)?
        .is_some())
}

/// Every document of `policy_id` the node holds blocks of, with its
/// collection's short ID and its own.
pub(crate) async fn documents(stores: &Stores, policy_id: &str) -> Result<Vec<(u32, u64)>> {
    let prefix = keys::documents(policy_id);
    Ok(scan(stores, prefix)
        .await?
        .into_iter()
        .filter(|(key, _)| key.ends_with(b"/home"))
        .filter_map(|(_, value)| {
            let text = String::from_utf8_lossy(&value).into_owned();
            let (collection, doc) = text.split_once(':')?;
            Some((collection.parse().ok()?, doc.parse().ok()?))
        })
        .collect())
}
