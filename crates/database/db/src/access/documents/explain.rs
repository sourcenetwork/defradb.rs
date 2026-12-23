//! What a node holds of one document under a policy, block by block, with
//! each block's verdict and why: read in one snapshot, writing nothing.

use std::collections::{BTreeMap, BTreeSet};

use cid::Cid;
use defra_core::block::Block;
use relationship_log::{Outcome, Refusal, Wait, DECRYPT, FINALIZE, READ, SHARE, WRITE};
use serde::Serialize;
use storage::corekv::Store;

use super::error::Result;
use super::judge::judgement_of;
use crate::access::relationships::Stores;
use crate::database::DB;

/// A document under a policy as the node judges it now.
#[derive(Clone, Debug, Serialize)]
pub struct DocumentExplained {
    #[serde(rename = "docID")]
    pub doc_id: String,
    /// Its create counts in the whole log.
    pub exists: bool,
    /// Some create of it is final: its stamps count.
    #[serde(rename = "finalCreate")]
    pub final_create: bool,
    pub owner: Option<String>,
    /// Who holds `read`, `share` and `decrypt` on it in the whole log.
    pub holders: Holders,
    /// Its create counts and this node's own identity does not hold `share`
    /// on it: nobody whose log agrees sends it more of the document, so the
    /// copy is no longer maintained. Worked out each time, never stored.
    pub frozen: bool,
    pub blocks: Vec<BlockExplained>,
}

/// The actors holding each permission that governs where a document goes,
/// in order, with the policy's defaults and implications applied.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Holders {
    /// Whom a node answers about the document.
    pub read: Vec<String>,
    /// The nodes the document's blocks may be sent to.
    pub share: Vec<String>,
    /// The nodes the document's key may be handed to; it gates nothing yet.
    pub decrypt: Vec<String>,
}

/// One stored composite block and its verdict.
#[derive(Clone, Debug, Serialize)]
pub struct BlockExplained {
    pub cid: String,
    pub height: u64,
    pub author: String,
    pub parents: Vec<String>,
    /// The operations it pins; for a first block, the creates its author
    /// signed.
    pub pin: Vec<String>,
    /// It links field blocks: it carries data.
    #[serde(rename = "hasData")]
    pub has_data: bool,
    pub delete: bool,
    /// `valid`, `void`, `waiting` or `refused`.
    pub state: &'static str,
    /// A stamp that counts: final, vouching for what is beneath it.
    pub stamp: bool,
    /// The verdict the node keeps, and serves reads from, as its last
    /// judgement of the document left it: `state` and `stamp` until a
    /// judgement the log's change owes has run. `None` when it keeps none.
    #[serde(rename = "keptState")]
    pub kept_state: Option<&'static str>,
    #[serde(rename = "keptStamp")]
    pub kept_stamp: bool,
    /// Beneath a stamp that counts.
    #[serde(rename = "beneathStamp")]
    pub beneath_stamp: bool,
    /// Its author's standing in the view it pins, and in the whole log.
    #[serde(rename = "writerInPin")]
    pub writer_in_pin: bool,
    #[serde(rename = "finalizerInPin")]
    pub finalizer_in_pin: bool,
    #[serde(rename = "writerInLog")]
    pub writer_in_log: bool,
    #[serde(rename = "finalizerInLog")]
    pub finalizer_in_log: bool,
    /// What it waits for, when it waits: `{kind, id}`.
    pub awaits: Option<Awaited>,
    /// Why the block has its state, in words.
    pub reason: String,
}

/// What a block waits for.
#[derive(Clone, Debug, Serialize)]
pub struct Awaited {
    /// `operation`, `block` or `create`.
    pub kind: &'static str,
    pub id: String,
}

impl<S> DB<S>
where
    S: Store,
{
    /// Every block the node stores of `doc_id` under `policy_id`, judged
    /// against the log it holds now, each with the reason for its verdict.
    pub async fn explain_document(
        &self,
        policy_id: &str,
        doc_id: &str,
    ) -> crate::Result<DocumentExplained> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let blockstore = txn.blockstore()?;
        let node = self.node_did().map(|did| did.to_string());
        let explained = explain(
            &Stores::of(&systemstore),
            policy_id,
            doc_id,
            node.as_deref(),
        )
        .await
        .map_err(|e| crate::Error::Other(e.to_string()))?;
        let mut explained = explained;
        for block in &mut explained.blocks {
            let Ok(cid) = block.cid.parse::<Cid>() else {
                continue;
            };
            if let Some(bytes) = blockstore.get(&cid.to_bytes()).await? {
                if let Ok(decoded) = Block::from_dag_cbor(&bytes) {
                    block.height = decoded.delta.priority();
                    block.has_data = decoded.links.as_ref().is_some_and(|l| !l.is_empty());
                }
            }
        }
        let _ = txn.discard();
        Ok(explained)
    }
}

/// `node` is this node's DID, `None` when it has no identity.
async fn explain(
    stores: &Stores,
    policy_id: &str,
    doc_id: &str,
    node: Option<&str>,
) -> Result<DocumentExplained> {
    let (judgement, cached, records) = judgement_of(stores, policy_id, doc_id).await?;
    let state = &cached.state;
    let object = doc_id.to_owned();
    let children: BTreeMap<Cid, Vec<Cid>> =
        records
            .iter()
            .fold(BTreeMap::new(), |mut children, (cid, record)| {
                for parent in &record.parents {
                    children.entry(*parent).or_default().push(*cid);
                }
                children
            });
    let stamps: BTreeSet<Cid> = judgement
        .blocks
        .iter()
        .filter(|(_, outcome)| matches!(outcome, Outcome::Stored(v) if v.stamp))
        .map(|(cid, _)| *cid)
        .collect();
    let beneath_stamp = |cid: &Cid| {
        let mut pending: Vec<Cid> = children.get(cid).cloned().unwrap_or_default();
        let mut seen = BTreeSet::new();
        while let Some(at) = pending.pop() {
            if !seen.insert(at) {
                continue;
            }
            if stamps.contains(&at) {
                return true;
            }
            pending.extend(children.get(&at).into_iter().flatten().copied());
        }
        false
    };
    let mut blocks = Vec::with_capacity(records.len());
    for (cid, record) in &records {
        let pin = if record.first {
            state.creates_by(&object, &record.author)
        } else {
            record.pin.clone()
        };
        let in_pin = |permission: &str| {
            !pin.is_empty()
                && pin.iter().all(|op| state.holds(op))
                && state
                    .holds_in_pin(&pin, &object, &record.author, permission)
                    .unwrap_or(false)
        };
        let in_log = |permission: &str| {
            state
                .holds_permission(&object, &record.author, permission)
                .unwrap_or(false)
        };
        let kept = super::judge::kept(stores, policy_id, doc_id, cid)
            .await?
            .map(|verdict| super::judge::kept_words(&verdict));
        let mut block = BlockExplained {
            cid: cid.to_string(),
            height: 0,
            author: record.author.clone(),
            parents: record.parents.iter().map(ToString::to_string).collect(),
            pin: pin.iter().map(ToString::to_string).collect(),
            has_data: false,
            delete: record.delete,
            state: "waiting",
            stamp: false,
            kept_state: kept.map(|(state, _)| state),
            kept_stamp: kept.is_some_and(|(_, stamp)| stamp),
            beneath_stamp: beneath_stamp(cid),
            writer_in_pin: in_pin(WRITE),
            finalizer_in_pin: in_pin(FINALIZE),
            writer_in_log: in_log(WRITE),
            finalizer_in_log: in_log(FINALIZE),
            awaits: None,
            reason: String::new(),
        };
        match judgement.blocks.get(cid) {
            Some(Outcome::Waiting(wait)) => {
                let (kind, id, reason) = match wait {
                    Wait::Operation(op) => (
                        "operation",
                        op.to_string(),
                        format!("waits for the relationship operation {op} it pins"),
                    ),
                    Wait::Block(parent) if parent == cid => (
                        "create",
                        doc_id.to_owned(),
                        "waits for the document's create by its author: the log holds none"
                            .to_owned(),
                    ),
                    Wait::Block(parent) => (
                        "block",
                        parent.to_string(),
                        format!(
                            "waits for its parent block {parent}, not held, waiting or refused"
                        ),
                    ),
                };
                block.awaits = Some(Awaited { kind, id });
                block.reason = reason;
            }
            Some(Outcome::Refused(refusal)) => {
                block.state = "refused";
                block.reason = match refusal {
                    Refusal::PinShrinks { parent } => {
                        format!("refused: it pins less of the log than its parent {parent}")
                    }
                    Refusal::NoStanding => "refused: its author may neither write nor finalize the document in what it pins".to_owned(),
                    Refusal::DeleteByOther => "refused: only the document's owner deletes it".to_owned(),
                };
            }
            Some(Outcome::Stored(verdict)) => {
                block.state = if verdict.valid { "valid" } else { "void" };
                block.stamp = verdict.stamp;
                block.reason = stored_reason(&block, verdict.valid, &judgement);
            }
            None => block.reason = "not judged".to_owned(),
        }
        blocks.push(block);
    }
    let holders = |permission: &str| state.holders(&object, permission).unwrap_or_default();
    let shared_here = state
        .holds_permission(
            &object,
            &node.unwrap_or(super::share::EVERYONE).to_owned(),
            SHARE,
        )
        .unwrap_or(false);
    Ok(DocumentExplained {
        doc_id: doc_id.to_owned(),
        exists: judgement.exists,
        final_create: judgement.final_create,
        owner: judgement.owner.clone(),
        holders: Holders {
            read: holders(READ),
            share: holders(SHARE),
            decrypt: holders(DECRYPT),
        },
        frozen: judgement.exists && !shared_here,
        blocks,
    })
}

fn stored_reason(
    block: &BlockExplained,
    valid: bool,
    judgement: &relationship_log::DocumentJudgement<crate::collection::identity::AcpDomain>,
) -> String {
    let not_a_stamp = if !judgement.final_create {
        " It is not a stamp: the document's create is tentative, so nothing in it is."
    } else {
        " It is not a stamp: its author does not finalize the document in what it pins."
    };
    if !judgement.exists {
        return "void: the document's create does not count in this node's log".to_owned();
    }
    if block.stamp {
        return if valid {
            "a stamp that counts: final, and vouches for every block beneath it whose author its pinned view accepts as a writer".to_owned()
        } else {
            "a stamp that counts, vouching for what is beneath it; its own data does not count, as its author is no writer where it pins".to_owned()
        };
    }
    if valid {
        return if !block.writer_in_log {
            format!("valid and final: a counting stamp above it vouches for it, though its author no longer holds the write permission in the whole log.{not_a_stamp}")
        } else if block.beneath_stamp {
            format!("valid: its author writes in the whole log and in its pin, and a counting stamp is above it (final if that stamp saw its author as a writer).{not_a_stamp}")
        } else {
            format!("valid, tentative: its author writes in the whole log and in what it pins; a revocation it has not seen would void it.{not_a_stamp}")
        };
    }
    if !block.writer_in_log {
        return "void: its author does not hold the write permission in the whole log (revoked, its grant void, or the revision in force no longer gives it to that relation), and no counting stamp vouches for it".to_owned();
    }
    "void: the grant it relied on in what it pins is void in the whole log, and no counting stamp vouches for it".to_owned()
}
