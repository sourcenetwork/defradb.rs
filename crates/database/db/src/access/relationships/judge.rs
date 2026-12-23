//! Judging a policy's log: every operation the node holds, under the
//! revisions in force, gives one valid set; the store's view is then made
//! equal to what that set says.
//!
//! Judged states of the log are kept between transactions (`cache`). A
//! transaction takes the most grown one its view holds every operation of,
//! adds what its view holds beyond it, and judges the operations it records
//! on top one at a time; only what those add is written to the view. A
//! revocation, a bump, no state the view can grow, or a change of the
//! revisions in force judges the whole log again and rewrites the view to
//! match.

use std::sync::Arc;

use cid::Cid;
use rapidhash::{HashSetExt as _, RapidHashSet};
use relationship_log::{Added, Log, LogState};

use super::cache::{self, Cached};
use super::error::{RelationshipError, Result};
use super::materialize::{materialize, materialize_one, materialize_withdrawal};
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
    /// Each revocation judged against a grown state, with the operations
    /// whose validity it changed; empty when the whole log was judged.
    pub(crate) withdrew: Vec<(Cid, Vec<Cid>)>,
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
    judge_in(stores, policy_id, tips, fresh, false).await
}

/// [`judge`], writing the whole view and the refusal marks again when
/// `rewrite`: the view a kept state was grown against was written under
/// what its operations were judged under then.
async fn judge_in(
    stores: &Stores,
    policy_id: &str,
    tips: &[Cid],
    fresh: &[Fresh],
    rewrite: bool,
) -> Result<Judgement> {
    store::watch_withdrawals(stores, policy_id).await?;
    let lookup = lookup_of(stores, policy_id).await?;
    let fingerprint = cache::fingerprint(&lookup);
    let unless: Vec<Cid> = fresh.iter().map(|one| one.cid).collect();
    let grown = match fitting(stores, policy_id, &fingerprint, &unless).await? {
        Some(mut state) => {
            catch_up(stores, policy_id, &mut state, tips).await?;
            grow(stores, policy_id, state, fresh).await?
        }
        None => None,
    };
    let after = store::heads(stores, policy_id).await?;
    let mut withdrew = Vec::new();
    let mut incremental = None;
    if let Some((state, added)) = grown {
        let mut whole_view = false;
        for (one, added) in fresh.iter().zip(&added) {
            match added {
                Added::Withdrew { changed } => {
                    if !materialize_withdrawal(stores, policy_id, &lookup, &state, one, changed)
                        .await?
                    {
                        whole_view = true;
                    }
                    withdrew.push((one.cid, changed.clone()));
                }
                added => materialize_one(stores, policy_id, &lookup, &state, one, added).await?,
            }
        }
        if whole_view || rewrite {
            let held = store::held(stores, policy_id).await?;
            mark_refusals(stores, policy_id, &state).await?;
            materialize(stores, policy_id, &lookup, &state, &held).await?;
            withdrew.clear();
            incremental = Some((state, held));
        } else {
            incremental = Some((state, Vec::new()));
        }
    }
    let (state, held) = match incremental {
        Some(grown) => grown,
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
        withdrew,
    })
}

/// Judge `policy_id`'s log again as the transaction of `stores` holds it,
/// and make the view match: after something besides an operation changed,
/// such as a collection entering the policy or a fork settling otherwise.
pub(crate) async fn judge_again(stores: &Stores, policy_id: &str) -> Result<Judgement> {
    let tips = store::heads(stores, policy_id).await?;
    judge_in(stores, policy_id, &tips, &[], true).await
}

/// The most grown kept state judged under `fingerprint` that the view of
/// `stores` holds every operation of, holding none of `unless`, taken out
/// to grow: its tips are held, and an operation is held only with its whole
/// causal past.
async fn fitting(
    stores: &Stores,
    policy_id: &str,
    fingerprint: &str,
    unless: &[Cid],
) -> Result<Option<LogState<AcpDomain>>> {
    'states: for candidate in cache::candidates(policy_id, fingerprint, unless) {
        for tip in &candidate.tips {
            if !store::holds(stores, policy_id, tip).await? {
                continue 'states;
            }
        }
        if let Some(state) = cache::take(policy_id, &candidate) {
            return Ok(Some(state));
        }
    }
    Ok(None)
}

/// Operations a catch-up adds between yields to the other tasks on its core.
const CATCH_UP_YIELD_OPERATIONS: usize = 256;

/// Add to `state` every operation the view of `stores` holds that `state`
/// does not, each after its parents: the ones in the causal past of `heads`,
/// `heads` included, which is every operation the view holds.
async fn catch_up(
    stores: &Stores,
    policy_id: &str,
    state: &mut LogState<AcpDomain>,
    heads: &[Cid],
) -> Result<()> {
    let mut missing = Vec::new();
    let mut seen = RapidHashSet::new();
    let mut pending: Vec<Cid> = heads.to_vec();
    while let Some(cid) = pending.pop() {
        if state.holds(&cid) || !seen.insert(cid) {
            continue;
        }
        let held = store::held_one(stores, policy_id, &cid)
            .await?
            .ok_or_else(|| RelationshipError::Judge {
                policy_id: policy_id.to_owned(),
                reason: format!("operation {cid} is in the log's past but not held"),
            })?;
        pending.extend(held.parents.iter().copied());
        missing.push((held.height, cid, held));
    }
    missing.sort_by_key(|(height, cid, _)| (*height, *cid));
    let failed = |e: relationship_log::Error| RelationshipError::Judge {
        policy_id: policy_id.to_owned(),
        reason: e.to_string(),
    };
    for (at, (_, cid, held)) in missing.into_iter().enumerate() {
        if at > 0 && at % CATCH_UP_YIELD_OPERATIONS == 0 {
            workers::yield_now().await;
        }
        let creator = match &held.action {
            super::ActionBody::Create(create) => {
                store::creator_of(stores, policy_id, &create.object).await?
            }
            _ => None,
        };
        state.add(held.operation(cid), creator).map_err(failed)?;
    }
    Ok(())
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
        let bump = matches!(one.held.action, super::ActionBody::Bump(_));
        match state
            .add(one.held.operation(one.cid), creator)
            .map_err(failed)?
        {
            Added::Again => return Ok(None),
            // A bump moves a collection's revision in force: every verdict
            // under it is judged again with the whole view.
            Added::Withdrew { .. } if bump => return Ok(None),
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
/// the kept state of exactly these operations, else a kept state grown to
/// them, else the whole log judged now; kept either way. Writes nothing.
pub(crate) async fn current(stores: &Stores, policy_id: &str) -> Result<Arc<Cached>> {
    let lookup = lookup_of(stores, policy_id).await?;
    let fingerprint = cache::fingerprint(&lookup);
    let tips = store::heads(stores, policy_id).await?;
    if let Some(cached) = cache::exact(policy_id, &tips, &fingerprint) {
        return Ok(cached);
    }
    let state = match fitting(stores, policy_id, &fingerprint, &[]).await? {
        Some(mut state) => {
            catch_up(stores, policy_id, &mut state, &tips).await?;
            state
        }
        None => whole(stores, policy_id, &lookup).await?.0,
    };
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
        withdrew: Vec::new(),
    })
}
