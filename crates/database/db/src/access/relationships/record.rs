//! Taking operations in, on write and on merge: each is checked for its shape,
//! stored once its whole causal past is held or kept waiting until it is, and
//! then the log is judged. An operation its own past does not authorize is
//! stored all the same, marked refused: an operation naming it as a parent can
//! then be judged, and a fork in the policy can make it count.

use cid::Cid;

use super::error::Result;
use super::intake::{verify, OperationBlocks};
use super::judge::{judge, Fresh, Judgement};
use super::store::{self, Stores};
use super::HeldOperation;

/// What recording some operations did.
pub(crate) struct Recorded {
    /// The CIDs of the operations given, in order.
    pub(crate) given: Vec<Cid>,
    /// The operations stored now, waiting ones released included.
    pub(crate) stored: Vec<Cid>,
    /// The operations given that still wait for their past.
    pub(crate) waiting: Vec<Cid>,
    pub(crate) judgement: Judgement,
}

/// Record `operations` of `policy_id` in the transaction of `stores` and
/// judge the log. `attesting` is the node, when it wrote them for callers
/// whose keys it does not hold; received operations are recorded without.
/// A stored revocation or bump owes every document of the policy a new
/// judgement, drained through `requests`.
pub(crate) async fn record(
    stores: &Stores,
    policy_id: &str,
    operations: &[OperationBlocks],
    attesting: Option<&str>,
    requests: Option<&crate::owed::Requests>,
) -> Result<Recorded> {
    let tips = store::heads(stores, policy_id).await?;
    let mut given = Vec::with_capacity(operations.len());
    let mut stored = Vec::new();
    let mut fresh = Vec::new();
    let mut withdrawing = None;
    for blocks in operations {
        let verified = verify(policy_id, blocks, attesting)?;
        given.push(verified.cid);
        if store::held_one(stores, policy_id, &verified.cid)
            .await?
            .is_some()
        {
            continue;
        }
        match held_with_past(stores, policy_id, &verified).await? {
            Some(held) => {
                if held.action.withdraws() {
                    withdrawing = Some(verified.cid);
                }
                store::put(stores, policy_id, &verified.cid, blocks, &held, true).await?;
                stored.push(verified.cid);
                fresh.push(Fresh {
                    cid: verified.cid,
                    held,
                });
            }
            None => {
                store::put_waiting(
                    stores,
                    policy_id,
                    &verified.cid,
                    &verified.document_cid,
                    blocks,
                )
                .await?
            }
        }
    }
    loop {
        let mut released = false;
        for (cid, blocks) in store::waiting(stores, policy_id).await? {
            let verified = verify(policy_id, &blocks, None)?;
            let Some(held) = held_with_past(stores, policy_id, &verified).await? else {
                continue;
            };
            if held.action.withdraws() {
                withdrawing = Some(cid);
            }
            store::put(stores, policy_id, &cid, &blocks, &held, true).await?;
            store::release(stores, policy_id, &cid).await?;
            stored.push(cid);
            fresh.push(Fresh { cid, held });
            released = true;
        }
        if !released {
            break;
        }
    }
    for one in &fresh {
        if let super::ActionBody::Create(create) = &one.held.action {
            crate::access::documents::owed::owe_judgement(
                &stores.systemstore,
                policy_id,
                &create.object,
                requests,
            )
            .await
            .map_err(|e| super::RelationshipError::Judge {
                policy_id: policy_id.to_owned(),
                reason: e.to_string(),
            })?;
        }
    }
    if let Some(cid) = withdrawing {
        store::withdraw(stores, policy_id, &cid).await?;
        crate::access::documents::owed::owe_judgements(&stores.systemstore, policy_id, requests)
            .await
            .map_err(|e| super::RelationshipError::Judge {
                policy_id: policy_id.to_owned(),
                reason: e.to_string(),
            })?;
    }
    let waiting = given
        .iter()
        .filter(|cid| !stored.contains(cid))
        .copied()
        .collect::<Vec<_>>();
    let mut still = Vec::new();
    for cid in waiting {
        if store::held_one(stores, policy_id, &cid).await?.is_none() {
            still.push(cid);
        }
    }
    let judgement = judge(stores, policy_id, &tips, &fresh).await?;
    Ok(Recorded {
        given,
        stored,
        waiting: still,
        judgement,
    })
}

/// The operation as held, once every parent is held; `None` while one is not.
async fn held_with_past(
    stores: &Stores,
    policy_id: &str,
    verified: &super::intake::Verified,
) -> Result<Option<HeldOperation>> {
    let mut height = 0;
    for parent in &verified.block.body.parents {
        match store::held_one(stores, policy_id, parent).await? {
            Some(held) => height = height.max(held.height),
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
