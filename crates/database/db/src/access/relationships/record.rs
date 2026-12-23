//! Taking operations in, on write and on merge: each is checked for its shape,
//! stored once its whole causal past is held or kept waiting until it is, and
//! then the log is judged. An operation its own past does not authorize is
//! stored all the same, marked refused: an operation naming it as a parent can
//! then be judged, and a fork in the policy can make it count.
//!
//! A received bump waits for the collection version record it names. A
//! received create also waits for its document's first block, which binds
//! the document to its creator, and is refused when it names another
//! collection or other links than that block does.

use cid::Cid;

use super::body::ActionBody;
use super::created::created_of;
use super::error::{RelationshipError, Result};
use super::intake::{verify, OperationBlocks, Verified};
use super::judge::{judge, Fresh, Judgement};
use super::store::{self, Stores};
use super::HeldOperation;

/// What recording some operations did.
pub(crate) struct Recorded {
    /// The CIDs of the operations given that passed intake, in order.
    pub(crate) given: Vec<Cid>,
    /// The operations stored now, waiting ones released included.
    pub(crate) stored: Vec<Cid>,
    /// The operations given that still wait for their past.
    pub(crate) waiting: Vec<Cid>,
    /// Received operations wrong on their own, never stored, with the reason.
    pub(crate) rejected: Vec<(String, String)>,
    pub(crate) judgement: Judgement,
}

/// Where a verified operation goes.
enum Placed {
    Held(Box<HeldOperation>),
    Waits,
    Rejected(String),
}

/// Record `operations` of `policy_id` in the transaction of `stores` and
/// judge the log. `attesting` is the node, when it wrote them for callers
/// whose keys it does not hold; received operations are recorded without,
/// and one wrong on its own is set aside instead of failing the others. Each
/// stored operation owes the documents whose verdicts it can change a new
/// judgement, drained through `requests`: a grant or create the objects it
/// reaches, a revocation the objects it and the operations it changed
/// reach, and a bump, or a revocation judged with the whole log, every
/// document of the policy.
pub(crate) async fn record(
    stores: &Stores,
    policy_id: &str,
    operations: &[OperationBlocks],
    attesting: Option<&str>,
    requests: Option<&crate::owed::Requests>,
) -> Result<Recorded> {
    let received = attesting.is_none();
    let tips = store::heads(stores, policy_id).await?;
    let mut given = Vec::with_capacity(operations.len());
    let mut stored = Vec::new();
    let mut fresh = Vec::new();
    let mut rejected = Vec::new();
    for blocks in operations {
        let verified = match verify(policy_id, blocks, attesting) {
            Ok(verified) => verified,
            Err(error) if received => {
                rejected.push((cid_of(blocks), error.to_string()));
                continue;
            }
            Err(error) => return Err(error),
        };
        given.push(verified.cid);
        if store::holds(stores, policy_id, &verified.cid).await? {
            continue;
        }
        match place(stores, policy_id, &verified, received).await? {
            Placed::Held(held) => {
                store::put(stores, policy_id, &verified.cid, blocks, &held, true).await?;
                store::release_if_waiting(stores, policy_id, &verified.cid).await?;
                stored.push(verified.cid);
                fresh.push(Fresh {
                    cid: verified.cid,
                    held: *held,
                });
            }
            Placed::Waits => {
                store::put_waiting(
                    stores,
                    policy_id,
                    &verified.cid,
                    &verified.document_cid,
                    blocks,
                )
                .await?
            }
            Placed::Rejected(reason) => {
                let cid = verified.cid;
                rejected.push((
                    cid.to_string(),
                    format!("operation {cid} is refused: {reason}"),
                ));
            }
        }
    }
    loop {
        let mut released = false;
        for (cid, blocks) in store::waiting(stores, policy_id).await? {
            if store::holds(stores, policy_id, &cid).await? {
                store::release(stores, policy_id, &cid).await?;
                continue;
            }
            let verified = verify(policy_id, &blocks, None)?;
            match place(stores, policy_id, &verified, true).await? {
                Placed::Waits => continue,
                Placed::Rejected(reason) => {
                    store::release(stores, policy_id, &cid).await?;
                    rejected.push((
                        cid.to_string(),
                        format!("operation {cid} is refused: {reason}"),
                    ));
                }
                Placed::Held(held) => {
                    store::put(stores, policy_id, &cid, &blocks, &held, true).await?;
                    store::release(stores, policy_id, &cid).await?;
                    stored.push(cid);
                    fresh.push(Fresh { cid, held: *held });
                    released = true;
                }
            }
        }
        if !released {
            break;
        }
    }
    let mut still = Vec::new();
    for cid in given.iter().filter(|cid| !stored.contains(cid)) {
        if !store::holds(stores, policy_id, cid).await?
            && !rejected.iter().any(|(one, _)| *one == cid.to_string())
        {
            still.push(*cid);
        }
    }
    let judgement = judge(stores, policy_id, &tips, &fresh).await?;
    // Only a withdrawal its own past authorizes takes anything away: a refused
    // one owes no document anything and serializes against no judge.
    let withdrawing = fresh
        .iter()
        .filter(|one| one.held.action.withdraws() && !judgement.refused(&one.cid))
        .map(|one| one.cid)
        .next_back();
    let owed = match withdrawing {
        Some(cid) => {
            store::withdraw(stores, policy_id, &cid).await?;
            owed_by_withdrawals(stores, policy_id, &fresh, &judgement).await?
        }
        None => Some(owed_by(&fresh, &judgement)),
    };
    match owed {
        None => {
            crate::access::documents::owed::owe_judgements(
                &stores.systemstore,
                policy_id,
                requests,
            )
            .await
            .map_err(|e| judge_failed(policy_id, e))?;
        }
        Some(owed) => {
            for object in owed {
                crate::access::documents::owed::owe_judgement(
                    &stores.systemstore,
                    policy_id,
                    &object,
                    requests,
                )
                .await
                .map_err(|e| judge_failed(policy_id, e))?;
            }
        }
    }
    Ok(Recorded {
        given,
        stored,
        waiting: still,
        rejected,
        judgement,
    })
}

/// The objects whose documents `fresh`, withdrawing nothing, owes a
/// judgement: every create's own document, which a first block waits for;
/// and, for each grant and create that counts, every object whose standing
/// it can change, the one it names and those reaching it through usersets
/// and links. Nothing else changes a verdict: such an operation changes no
/// other operation's validity, and no pinned view held before holds it.
fn owed_by(fresh: &[Fresh], judgement: &Judgement) -> std::collections::BTreeSet<String> {
    let mut owed: std::collections::BTreeSet<String> = fresh
        .iter()
        .filter_map(|one| match &one.held.action {
            ActionBody::Create(create) => Some(create.object.clone()),
            _ => None,
        })
        .collect();
    let named: Vec<&String> = fresh
        .iter()
        .filter(|one| judgement.valid(&one.cid))
        .filter_map(|one| match &one.held.action {
            ActionBody::Grant(tuple) => Some(&tuple.object),
            ActionBody::Create(create) => Some(&create.object),
            ActionBody::Revoke(_) | ActionBody::Bump(_) => None,
        })
        .collect();
    if !named.is_empty() {
        owed.extend(judgement.log_state().reaching(named));
    }
    owed
}

/// The objects whose documents `fresh`, holding a withdrawal, owes a
/// judgement, when every withdrawal among them was judged against a grown
/// state; `None` when one was not, or is a bump, and every document is owed
/// one. A revocation changes the verdicts that read its tuple and those
/// that read the operations whose validity it changed, so it owes the
/// objects those name and every object reaching them, as a grant does.
async fn owed_by_withdrawals(
    stores: &Stores,
    policy_id: &str,
    fresh: &[Fresh],
    judgement: &Judgement,
) -> Result<Option<std::collections::BTreeSet<String>>> {
    let mut named: Vec<String> = Vec::new();
    for one in fresh {
        if !one.held.action.withdraws() || judgement.refused(&one.cid) {
            continue;
        }
        let ActionBody::Revoke(tuple) = &one.held.action else {
            return Ok(None);
        };
        let Some((_, changed)) = judgement.withdrew.iter().find(|(cid, _)| *cid == one.cid) else {
            return Ok(None);
        };
        named.push(tuple.object.clone());
        for cid in changed {
            let Some(held) = store::held_one(stores, policy_id, cid).await? else {
                return Ok(None);
            };
            named.push(match &held.action {
                ActionBody::Grant(tuple) | ActionBody::Revoke(tuple) => tuple.object.clone(),
                ActionBody::Create(create) => create.object.clone(),
                ActionBody::Bump(_) => return Ok(None),
            });
        }
    }
    let mut owed = owed_by(fresh, judgement);
    owed.extend(judgement.log_state().reaching(named.iter()));
    Ok(Some(owed))
}

fn judge_failed<E>(policy_id: &str, error: E) -> RelationshipError
where
    E: std::fmt::Display,
{
    RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason: error.to_string(),
    }
}

/// The CID an operation's collection block would have, as text, for a
/// rejection that could not decode it.
fn cid_of(blocks: &OperationBlocks) -> String {
    defra_core::block::generate_cid_from_bytes(&blocks.block)
        .map(|cid| cid.to_string())
        .unwrap_or_else(|_| "<undecodable>".to_owned())
}

/// Where `verified` goes: held once its causal past is; for a received
/// create, also once its document's first block bound the document, and
/// only when it names what that block does.
async fn place(
    stores: &Stores,
    policy_id: &str,
    verified: &Verified,
    received: bool,
) -> Result<Placed> {
    if let (ActionBody::Create(create), true) = (&verified.document.body.action, received) {
        match created_of(stores, policy_id, &create.object).await? {
            None => return Ok(Placed::Waits),
            Some(first) => {
                if let Some(reason) = first.contradicts(create) {
                    return Ok(Placed::Rejected(reason));
                }
            }
        }
    }
    if let (ActionBody::Bump(bump), true) = (&verified.document.body.action, received) {
        let held = crate::collection::identity::holds_version(
            &stores.systemstore,
            &bump.collection,
            &bump.version,
        )
        .await
        .map_err(super::RelationshipError::from)?;
        if !held {
            return Ok(Placed::Waits);
        }
    }
    Ok(match held_with_past(stores, policy_id, verified).await? {
        Some(held) => Placed::Held(Box::new(held)),
        None => Placed::Waits,
    })
}

/// The operation as held, once every parent is held; `None` while one is not.
async fn held_with_past(
    stores: &Stores,
    policy_id: &str,
    verified: &Verified,
) -> Result<Option<HeldOperation>> {
    let mut height = 0;
    for parent in &verified.block.body.parents {
        match store::held_height(stores, policy_id, parent).await? {
            Some(parent) => height = height.max(parent),
            None => return Ok(None),
        }
    }
    Ok(Some(HeldOperation {
        author: verified.document.body.author.clone(),
        signer: verified.signer.clone(),
        parents: verified.block.body.parents.clone(),
        action: verified.document.body.action.clone(),
        document: verified.document_cid,
        height: height + 1,
    }))
}
