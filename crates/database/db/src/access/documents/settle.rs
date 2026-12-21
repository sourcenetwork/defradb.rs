//! One composite block of a document under a policy, judged as it is stored:
//! the same steps on write and on merge. Its record is kept, the whole
//! document judged, and the document rebuilt from its valid blocks unless
//! the block simply added itself to them and no stored block's data is left
//! out of them. A peer's block refused for its author's standing is kept
//! apart; any other refusal fails the write or the merge.

use cid::Cid;
use defra_core::block::Block;
use relationship_log::{Outcome, Refusal};
use storage::corekv::Store;

use super::error::{store, DocumentError, Result};
use super::judge::{judge_document, DocumentJudged};
use super::rebuild::{rebuild, Rebuilt, Views};
use super::record::{put_record, BlockRecord};
use super::release::{release_on_commit, Release};
use crate::access::relationships::Stores;
use crate::collection::Collection;
use crate::database::DB;

/// A stored block of a document under a policy, as `settle` takes it.
pub(crate) struct Incoming<'b> {
    pub(crate) policy_id: &'b str,
    pub(crate) collection: &'b Collection,
    pub(crate) doc_id: &'b str,
    pub(crate) doc_short_id: u64,
    pub(crate) cid: Cid,
    pub(crate) block: &'b Block,
    pub(crate) author: String,
    /// Written on this node: a block it would judge void is not written.
    pub(crate) local: bool,
    /// Whether the block's data was already merged into the stored state.
    pub(crate) merged: bool,
    pub(crate) se_key: Option<&'b [u8]>,
}

fn reason(refusal: &Refusal<crate::collection::identity::AcpDomain>) -> String {
    match refusal {
        Refusal::PinShrinks { parent } => {
            format!("it pins less of the relationship log than its parent {parent} did")
        }
        Refusal::NoStanding => {
            "its author may neither write nor finalize the document in what the block pins"
                .to_owned()
        }
        Refusal::DeleteByOther => "only the document's owner deletes it".to_owned(),
    }
}

/// Whether a stored block of the document other than `cid` does not count
/// and carries data or a delete: what the ordinary merge would still resolve
/// against.
async fn uncounted_data(
    systemstore: &datastore::NamespaceView,
    judged: &DocumentJudged,
    cid: &Cid,
) -> Result<bool> {
    let blockstore = systemstore.sibling(storage::namespace::Namespace::Blockstore);
    for other in judged.judgement.blocks.keys() {
        if other == cid || judged.after.contains(other) {
            continue;
        }
        let Some(bytes) = blockstore.get(&other.to_bytes()).await.map_err(store)? else {
            continue;
        };
        let Ok(block) = Block::from_dag_cbor(&bytes) else {
            return Ok(true);
        };
        if super::record::carries_data(&block) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// What settling a block did.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct Settled {
    /// The document was rebuilt from its valid blocks.
    pub(crate) rebuilt: bool,
    /// A peer's block refused for its author's standing in what it pins,
    /// kept apart: no head, never counting, judged again with its document.
    /// The text the merge skips it with.
    pub(crate) kept_apart: Option<String>,
}

impl<S> DB<S>
where
    S: Store,
{
    /// Keep the record of `incoming`, judge its document, and make the
    /// document's state the merge of its valid blocks.
    pub(crate) async fn settle_block(
        &self,
        systemstore: &datastore::NamespaceView,
        incoming: Incoming<'_>,
    ) -> Result<Settled> {
        settle(
            systemstore,
            incoming,
            Some(&self.owed.requests),
            self.local_commit_release(),
        )
        .await
    }
}

/// [`DB::settle_block`], draining deferred indexes through `requests` and
/// releasing what waits on the document through `release`.
pub(crate) async fn settle(
    systemstore: &datastore::NamespaceView,
    incoming: Incoming<'_>,
    requests: Option<&crate::owed::Requests>,
    release: Option<&Release>,
) -> Result<Settled> {
    {
        let stores = Stores::of(systemstore);
        let record = BlockRecord::of(
            incoming.doc_id,
            &incoming.cid,
            incoming.block,
            incoming.author.clone(),
        )?;
        put_record(
            &stores,
            incoming.policy_id,
            incoming.doc_id,
            (
                incoming.collection.resolved_root_id(),
                incoming.doc_short_id,
            ),
            &incoming.cid,
            &record,
        )
        .await?;
        if record.first {
            if let Some(first) =
                crate::access::relationships::first_block_at(&stores, &incoming.cid).await?
            {
                crate::access::relationships::keep_first_block(
                    &stores,
                    incoming.policy_id,
                    incoming.doc_id,
                    &first,
                )
                .await?;
            }
        }
        let judged = judge_document(&stores, incoming.policy_id, incoming.doc_id).await?;
        release_on_commit(systemstore, release, &judged, incoming.doc_id).await?;
        let refused = |reason: String| DocumentError::Refused {
            doc_id: incoming.doc_id.to_owned(),
            cid: incoming.cid.to_string(),
            reason,
        };
        // Another block moved in or out of the refused set, or this one
        // builds on a refused block, whose parents it does not supersede:
        // the document's heads follow once its owed judgement runs, which
        // this transaction, writing heads of its own, leaves to that work.
        let on_refused = record
            .parents
            .iter()
            .any(|parent| matches!(judged.outcome(parent), Some(Outcome::Refused(_))));
        if on_refused
            || judged
                .refusals_changed
                .iter()
                .any(|cid| *cid != incoming.cid)
        {
            super::owed::owe_judgement(
                systemstore,
                incoming.policy_id,
                incoming.doc_id,
                requests,
            )
            .await?;
        }
        let mut kept_apart = None;
        match judged.outcome(&incoming.cid) {
            // Only standing depends on the records, which a fork can change:
            // the block is kept apart and judged again with its document.
            Some(Outcome::Refused(refusal @ Refusal::NoStanding)) if !incoming.local => {
                super::apart::keep(systemstore, incoming.doc_short_id, &incoming.cid).await?;
                kept_apart = Some(format!(
                    "{}; it is kept apart and judged again when the policy's records change",
                    refused(reason(refusal))
                ));
            }
            Some(Outcome::Refused(refusal)) => return Err(refused(reason(refusal))),
            Some(Outcome::Waiting(_)) if incoming.local => {
                return Err(refused(
                    "what it pins or builds on is not held by this node".to_owned(),
                ))
            }
            Some(Outcome::Stored(verdict))
                if incoming.local && !verdict.valid && !verdict.stamp =>
            {
                return Err(DocumentError::Void {
                    doc_id: incoming.doc_id.to_owned(),
                    author: incoming.author.clone(),
                    reason: if judged.judgement.exists {
                        "its author does not write the document in the relationship log".to_owned()
                    } else {
                        "the document's create does not count".to_owned()
                    },
                })
            }
            _ => {}
        }
        let mut others = judged.after.clone();
        let counts = others.remove(&incoming.cid);
        // The ordinary merge resolves against the field registers and heads,
        // which every stored block reached, so it gives the merge of the
        // blocks that count only when every block with data counts.
        let rebuilt = others != judged.before
            || (incoming.merged
                && (!counts || uncounted_data(systemstore, &judged, &incoming.cid).await?));
        if rebuilt {
            let outcome = rebuild(
                &Views::of(systemstore),
                requests,
                incoming.collection,
                incoming.doc_id,
                incoming.doc_short_id,
                &judged.before,
                &judged.after,
                judged.judgement.exists,
                incoming.se_key,
            )
            .await?;
            // A key the rebuild needs is not local yet: the document keeps its
            // state and is owed a judgement, made again once the key is here.
            if let Rebuilt::KeyWait(_) = outcome {
                super::owed::owe_judgement(
                    systemstore,
                    incoming.policy_id,
                    incoming.doc_id,
                    requests,
                )
                .await?;
            }
        }
        Ok(Settled {
            rebuilt,
            kept_apart,
        })
    }
}
