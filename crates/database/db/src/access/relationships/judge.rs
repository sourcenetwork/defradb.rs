//! Judging a policy's log: every operation the node holds, under the
//! revisions in force, gives one valid set; the store's view is then made
//! equal to what that set says. The whole log is judged each time (see
//! `materialize` for what is written), so the view is a function of the
//! operations held, whatever order they arrived in.

use cid::Cid;
use relationship_log::{Evaluation, Evaluator, Log};

use super::error::{RelationshipError, Result};
use super::materialize::materialize;
use super::store::{self, Stores};
use super::HeldOperation;
use crate::collection::identity::{lookup_in, AcpDomain, PolicyLookup};

/// What judging a log found.
pub(crate) struct Judgement {
    pub(crate) lookup: PolicyLookup,
    pub(crate) held: Vec<(Cid, HeldOperation)>,
    pub(crate) evaluation: Evaluation<AcpDomain>,
}

impl Judgement {
    /// Whether the operation `cid` counts.
    pub(crate) fn valid(&self, cid: &Cid) -> bool {
        self.evaluation.valid.contains(cid)
    }

    /// Whether the operation `cid` is refused in its own causal past.
    pub(crate) fn refused(&self, cid: &Cid) -> bool {
        self.evaluation.refused.contains(cid)
    }
}

/// Judge `policy_id`'s log in the transaction of `stores`, and rewrite the
/// view and the refusal marks to match it.
pub(crate) async fn judge(stores: &Stores, policy_id: &str) -> Result<Judgement> {
    store::watch_withdrawals(stores, policy_id).await?;
    let judgement = evaluate(stores, policy_id).await?;
    let marked = store::refused(stores, policy_id).await?;
    for cid in &marked {
        if !judgement.evaluation.refused.contains(cid) {
            store::mark_refused(stores, policy_id, cid, false).await?;
        }
    }
    for cid in &judgement.evaluation.refused {
        if !marked.contains(cid) {
            store::mark_refused(stores, policy_id, cid, true).await?;
        }
    }
    materialize(stores, policy_id, &judgement).await?;
    Ok(judgement)
}

/// Judge `policy_id`'s log as the transaction of `stores` holds it, writing
/// nothing.
pub(crate) async fn evaluate(stores: &Stores, policy_id: &str) -> Result<Judgement> {
    let lookup = lookup_in(&stores.systemstore, &stores.blockstore, policy_id)
        .await?
        .ok_or_else(|| RelationshipError::PolicyNotHeld(policy_id.to_owned()))?;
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
    let evaluation = Evaluator::new(&log, &context)
        .and_then(|evaluator| evaluator.whole())
        .map_err(|e| failed(e.to_string()))?;
    Ok(Judgement {
        lookup,
        held,
        evaluation,
    })
}
