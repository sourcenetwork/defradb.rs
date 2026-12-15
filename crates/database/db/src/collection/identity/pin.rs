use acp::ZanzibarStore as _;
use storage::corekv::Store;

use super::{keys, SignedVersion};
use crate::collection::ops::add::AddCollectionError;
use crate::txn::DbTxn;
use crate::{Error, Result};

/// The permission engine holds one definition per policy until a collection
/// moves to another revision with a bump. The first collection of a policy
/// defined on the node decides it: the revision that collection starts on.
/// Another collection must start on the same revision. The key is read
/// validated, so two first collections that commit at once decide in turn.
pub(crate) async fn pin_engine_revision<S>(
    txn: &DbTxn<S>,
    signed: &SignedVersion,
    policies: Option<&crate::DacPolicies>,
) -> Result<()>
where
    S: Store + 'static,
{
    let systemstore = txn.systemstore()?;
    let policy_id = &signed.record.body.policy;
    let revision = signed.record.body.revision.to_string();
    let key = keys::engine(policy_id);
    if let Some(pinned) = systemstore.get(&key).await.map_err(Error::from)? {
        if pinned.as_ref() == revision.as_bytes() {
            return Ok(());
        }
        return Err(Error::AddCollection(AddCollectionError::Policy(format!(
            "collection {} starts on revision {revision} of policy {policy_id}, but this node's collections of the policy are on revision {}: moving to another revision takes a bump, which is not built yet",
            signed.name,
            String::from_utf8_lossy(&pinned),
        ))));
    }
    systemstore
        .set(&key, revision.as_bytes())
        .await
        .map_err(Error::from)?;
    if signed.record.body.revision == signed.genesis {
        return Ok(());
    }
    let parsed = crate::access::dac::parse(&signed.definition)
        .map_err(|e| Error::AddCollection(AddCollectionError::Policy(e)))?;
    let mut policy = acp::policy_yaml::build_policy(&parsed, 0).map_err(|e| {
        Error::AddCollection(AddCollectionError::Policy(format!("invalid policy: {e}")))
    })?;
    policy.id = policy_id.clone();
    match policies.filter(|policies| !policies.joins_transactions()) {
        // A store outside the node's transactions, as a test fixture is.
        Some(policies) => policies.replace(&policy).await.map_err(Error::Other),
        None => acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?)
            .replace_policy(&policy)
            .await
            .map(|_| ())
            .map_err(|e| Error::Other(e.to_string())),
    }
}
