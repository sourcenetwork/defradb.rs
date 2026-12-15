//! Judging a policy's log: every operation the node holds, under the
//! revisions in force, gives one valid set; the store's view is then made
//! equal to what that set says.
//!
//! The judged state of the log is kept between transactions (`cache`).
//! Operations recorded on top of it that withdraw nothing (a grant, the first
//! create of an object) are judged one at a time against it, and only what
//! each adds is written to the view. A revocation, a bump, a state the cache
//! does not hold, or a change of the revisions in force judges the whole log
//! again and rewrites the view to match.

use std::sync::Arc;

use cid::Cid;
use relationship_log::{Added, Log, LogState};

use super::cache::{self, Cached};
use super::error::{RelationshipError, Result};
use super::materialize::{materialize, materialize_one};
use super::store::{self, Stores};
use super::HeldOperation;
use crate::collection::identity::{lookup_in, AcpDomain, PolicyLookup};

/// What judging a log found.
pub(crate) struct Judgement {
    pub(crate) lookup: PolicyLookup,
    /// Every held operation, when the whole log was read; empty when only
    /// new operations were judged.
    pub(crate) held: Vec<(Cid, HeldOperation)>,
    pub(crate) state: Arc<Cached>,
}

impl Judgement {
    /// Whether the operation `cid` counts.
    pub(crate) fn valid(&self, cid: &Cid) -> bool {
        self.state.state.valid(cid)
    }

    /// Whether the operation `cid` is refused in its own causal past.
    pub(crate) fn refused(&self, cid: &Cid) -> bool {
        self.state.state.refused(cid)
    }

    pub(crate) fn is_final(&self, cid: &Cid) -> bool {
        self.state.state.is_final(cid)
    }

    pub(crate) fn log_state(&self) -> &LogState<AcpDomain> {
        &self.state.state
    }
}

/// An operation stored in this transaction, to judge.
pub(crate) struct Fresh {
    pub(crate) cid: Cid,
    pub(crate) held: HeldOperation,
}

/// Judge `policy_id`'s log in the transaction of `stores`, `fresh` having
/// been stored on top of the log whose tips were `tips`, and make the view
/// and the refusal marks match.
pub(crate) async fn judge(
    stores: &Stores,
    policy_id: &str,
    tips: &[Cid],
    fresh: &[Fresh],
) -> Result<Judgement> {
    store::watch_withdrawals(stores, policy_id).await?;
    let lookup = lookup_of(stores, policy_id).await?;
    let fingerprint = cache::fingerprint(&lookup);
    let grown = match cache::take(policy_id, tips, &fingerprint) {
        Some(state) => grow(stores, policy_id, state, fresh).await?,
        None => None,
    };
    let after = store::heads(stores, policy_id).await?;
    let (state, held) = match grown {
        Some((state, added)) => {
            for (one, added) in fresh.iter().zip(&added) {
                materialize_one(stores, policy_id, &lookup, &state, one, added).await?;
            }
            (state, Vec::new())
        }
        None => {
            let (state, held) = whole(stores, policy_id, &lookup).await?;
            mark_refusals(stores, policy_id, &state).await?;
            materialize(stores, policy_id, &lookup, &state, &held).await?;
            (state, held)
        }
    };
    let cached = Arc::new(Cached {
        tips: after,
        fingerprint,
        state,
    });
    cache::keep(policy_id, cached.clone());
    Ok(Judgement {
        lookup,
        held,
        state: cached,
    })
}

/// Judge `policy_id`'s log again as the transaction of `stores` holds it,
/// and make the view match: after something besides an operation changed,
/// such as a collection entering the policy.
pub(crate) async fn judge_again(stores: &Stores, policy_id: &str) -> Result<Judgement> {
    let tips = store::heads(stores, policy_id).await?;
    judge(stores, policy_id, &tips, &[]).await
}

/// `state` with `fresh` added one at a time, or `None` when one of them
/// takes the whole log to judge again.
async fn grow(
    stores: &Stores,
    policy_id: &str,
    mut state: LogState<AcpDomain>,
    fresh: &[Fresh],
) -> Result<Option<(LogState<AcpDomain>, Vec<Added<AcpDomain>>)>> {
    let failed = |e: relationship_log::Error| RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason: e.to_string(),
    };
    let mut added = Vec::with_capacity(fresh.len());
    for one in fresh {
        let creator = match &one.held.action {
            super::ActionBody::Create(create) => {
                store::creator_of(stores, policy_id, &create.object).await?
            }
            _ => None,
        };
        match state
            .add(one.held.operation(one.cid), creator)
            .map_err(failed)?
        {
            Added::Again => return Ok(None),
            one => added.push(one),
        }
    }
    Ok(Some((state, added)))
}

async fn lookup_of(stores: &Stores, policy_id: &str) -> Result<PolicyLookup> {
    lookup_in(&stores.systemstore, &stores.blockstore, policy_id)
        .await?
        .ok_or_else(|| RelationshipError::PolicyNotHeld(policy_id.to_owned()))
}

/// The whole log as the transaction of `stores` holds it, judged.
async fn whole(
    stores: &Stores,
    policy_id: &str,
    lookup: &PolicyLookup,
) -> Result<(LogState<AcpDomain>, Vec<(Cid, HeldOperation)>)> {
    let held = store::held(stores, policy_id).await?;
    let failed = |reason: String| RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason,
    };
    let mut context = lookup
        .context()
        .map_err(|e| failed(e.to_string()))?
        .with_everyone("*".to_owned());
    for (object, creator) in store::creators(stores, policy_id).await? {
        context = context.with_creator(object, creator);
    }
    let log = Log::new(held.iter().map(|(cid, op)| op.operation(*cid)))
        .map_err(|e| failed(e.to_string()))?;
    let state = LogState::new(log, context).map_err(|e| failed(e.to_string()))?;
    Ok((state, held))
}

/// Make the refusal marks the ones `state` says.
async fn mark_refusals(
    stores: &Stores,
    policy_id: &str,
    state: &LogState<AcpDomain>,
) -> Result<()> {
    let marked = store::refused(stores, policy_id).await?;
    for cid in &marked {
        if !state.refused(cid) {
            store::mark_refused(stores, policy_id, cid, false).await?;
        }
    }
    for op in state.log().operations() {
        if state.refused(&op.id) && !marked.contains(&op.id) {
            store::mark_refused(stores, policy_id, &op.id, true).await?;
        }
    }
    Ok(())
}

/// The judged log of `policy_id` as the transaction of `stores` holds it:
/// the cached state when it is the one of these operations, else the whole
/// log judged now and cached. Writes nothing.
pub(crate) async fn current(stores: &Stores, policy_id: &str) -> Result<Arc<Cached>> {
    let lookup = lookup_of(stores, policy_id).await?;
    let fingerprint = cache::fingerprint(&lookup);
    let tips = store::heads(stores, policy_id).await?;
    if let Some(cached) = cache::peek(policy_id, &tips, &fingerprint) {
        return Ok(cached);
    }
    let (state, _) = whole(stores, policy_id, &lookup).await?;
    let cached = Arc::new(Cached {
        tips,
        fingerprint,
        state,
    });
    cache::keep(policy_id, cached.clone());
    Ok(cached)
}

/// Judge `policy_id`'s log as the transaction of `stores` holds it, writing
/// nothing.
pub(crate) async fn evaluate(stores: &Stores, policy_id: &str) -> Result<Judgement> {
    let lookup = lookup_of(stores, policy_id).await?;
    let fingerprint = cache::fingerprint(&lookup);
    let tips = store::heads(stores, policy_id).await?;
    let (state, held) = whole(stores, policy_id, &lookup).await?;
    Ok(Judgement {
        lookup,
        held,
        state: Arc::new(Cached {
            tips,
            fingerprint,
            state,
        }),
    })
}
