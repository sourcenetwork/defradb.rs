use storage::corekv::Store;

use super::SignedVersion;
use crate::access::relationships::{judge_again, Stores};
use crate::txn::DbTxn;
use crate::{Error, Result};

/// A new collection of a policy enters the view of the policy's relationship
/// log, in the transaction that defines it: its owner's tuple on the
/// collection object, the revision it starts on, and that revision's text for
/// the permission engine. Collections of one policy may be on different
/// revisions; each is judged under its own.
pub(crate) async fn enter_view<S>(
    txn: &DbTxn<S>,
    signed: &SignedVersion,
    policies: Option<&crate::DacPolicies>,
) -> Result<()>
where
    S: Store + 'static,
{
    let policy_id = &signed.record.body.policy;
    match policies {
        None => Ok(()),
        Some(policies) if policies.joins_transactions() => {
            judge_again(&Stores::of(&txn.systemstore()?), policy_id).await?;
            Ok(())
        }
        // A store outside the node's transactions, as a test fixture is,
        // keeps one body per policy and no log.
        Some(policies) => {
            if signed.record.body.revision == signed.genesis {
                return Ok(());
            }
            let policy = crate::access::relationships::engine_policy(policy_id, &signed.definition)
                .map_err(Error::Other)?;
            policies.replace(&policy).await.map_err(Error::Other)
        }
    }
}
