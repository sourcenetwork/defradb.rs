//! Judging a policy's log again after its revisions or its collections'
//! versions changed, as a fork does: the log from the start, then, as owed
//! work, every document under the policy. A revision that only extends the
//! chain in force changes no verdict until a bump names it, so it owes the
//! documents nothing.

use std::collections::BTreeMap;

use cid::Cid;

use super::error::{RelationshipError, Result};
use super::judge::judge_again;
use super::store::Stores;
use crate::collection::identity::{lookup_in, AcpDomain, PolicyLookup};

/// What a policy's records give the log: the revisions in force, the
/// versions in force with their revisions' positions, and the collections.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Records {
    in_force: Vec<Cid>,
    versions: BTreeMap<Cid, usize>,
    collections: BTreeMap<String, relationship_log::Collection<AcpDomain>>,
}

impl Records {
    fn of(lookup: &PolicyLookup) -> Self {
        Self {
            in_force: lookup.policy.chain.in_force().to_vec(),
            versions: lookup.versions.clone(),
            collections: lookup.collections.clone(),
        }
    }

    /// Whether the log judged under `self` may give another verdict than
    /// under `before`: anything but revisions added after the current one.
    fn changes_verdicts(&self, before: Option<&Self>) -> bool {
        let Some(before) = before else {
            return true;
        };
        before.versions != self.versions
            || before.collections != self.collections
            || !self.in_force.starts_with(&before.in_force)
    }
}

/// The records of `policy_id` as the transaction of `stores` holds them;
/// `None` when it holds no genesis of the policy.
pub(crate) async fn records_of(stores: &Stores, policy_id: &str) -> Result<Option<Records>> {
    Ok(
        lookup_in(&stores.systemstore, &stores.blockstore, policy_id)
            .await?
            .as_ref()
            .map(Records::of),
    )
}

/// After revisions or versions of `policy_id` were stored in the
/// transaction of `stores`, the records having been `before`: judge the log
/// again and, when that may change a verdict, owe every document of the
/// policy a judgement, drained through `requests`. Whether it did.
pub(crate) async fn records_stored(
    stores: &Stores,
    policy_id: &str,
    before: Option<&Records>,
    requests: Option<&crate::owed::Requests>,
) -> Result<bool> {
    let Some(after) = records_of(stores, policy_id).await? else {
        return Ok(false);
    };
    judge_again(stores, policy_id).await?;
    if !after.changes_verdicts(before) {
        return Ok(false);
    }
    crate::access::documents::owed::owe_judgements(&stores.systemstore, policy_id, requests)
        .await
        .map_err(|e| RelationshipError::Judge {
            policy_id: policy_id.to_owned(),
            reason: e.to_string(),
        })?;
    Ok(true)
}
