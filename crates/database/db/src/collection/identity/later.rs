use storage::corekv::Store;

use super::{keys, put_version, CollectionVersionRecord, VersionBody};
use crate::database::DB;
use crate::txn::DbTxn;
use crate::{Error, Result};

impl<S> DB<S>
where
    S: Store,
{
    /// Record `version`, a new version of a collection bound to its owner,
    /// as a signed version following the record of `previous`. Only the
    /// owner signs it. A collection with no owner in its policy has no
    /// records and is left alone.
    pub(crate) async fn record_later_version(
        &self,
        txn: &DbTxn<S>,
        context: &defra_core::RequestContext,
        version: &schema::CollectionVersion,
        previous: &schema::CollectionVersion,
    ) -> Result<()> {
        let Some(policy) = version.policy.as_ref() else {
            return Ok(());
        };
        let Some(owner) = policy.owner.as_deref() else {
            return Ok(());
        };
        let systemstore = txn.systemstore()?;
        let follows = systemstore
            .get(&keys::record(&previous.version_id))
            .await
            .map_err(Error::from)?
            .and_then(|text| String::from_utf8_lossy(&text).parse().ok());
        let refused = |message: String| {
            Error::AddCollection(crate::collection::ops::add::AddCollectionError::Policy(
                message,
            ))
        };
        let signer = self
            .record_signer(context)
            .map_err(|e| refused(e.to_string()))?;
        if signer.did() != owner {
            return Err(refused(format!(
                "only the owner of collection {} publishes its versions: the owner is {owner}, but this version would be signed by {}",
                version.name,
                signer.did()
            )));
        }
        let revision = policy
            .revision
            .as_deref()
            .and_then(|text| text.parse().ok())
            .ok_or_else(|| {
                refused(format!(
                    "collection {} names no policy revision",
                    version.name
                ))
            })?;
        let body = VersionBody {
            collection: version.collection_id.clone(),
            version: version.version_id.clone(),
            policy: policy.id.clone(),
            resource: policy.resource_name.clone(),
            revision,
            follows,
            owner: owner.to_owned(),
        };
        let record =
            CollectionVersionRecord::sign(body, &signer).map_err(|e| refused(e.to_string()))?;
        let (cid, bytes) = record.block().map_err(|e| refused(e.to_string()))?;
        put_version(&systemstore, &txn.blockstore()?, &record, &cid, &bytes).await
    }
}
