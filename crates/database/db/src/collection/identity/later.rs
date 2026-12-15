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
    /// records and is left alone. With `inputs` the signature is a prepared
    /// input: the attempt ends asking for it, and the next one finds it for
    /// the same bytes.
    pub(crate) async fn record_later_version(
        &self,
        txn: &DbTxn<S>,
        context: &defra_core::RequestContext,
        version: &schema::CollectionVersion,
        previous: &schema::CollectionVersion,
        inputs: Option<&query::prepared::PreparedInputMemo>,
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
        let publisher = self
            .record_publisher(context)
            .map_err(|e| refused(e.to_string()))?;
        if publisher.owner != owner {
            return Err(refused(format!(
                "only the owner of collection {} publishes its versions: the owner is {owner}, but this version is published by {}",
                version.name, publisher.owner
            )));
        }
        let signer = publisher.signer;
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
        let record = match inputs {
            Some(memo) => CollectionVersionRecord::sign_prepared(body, &signer, memo)
                .map_err(|e| refused(e.to_string()))?
                .map_err(|request| Error::Query(query::error::QueryError::NeedsInput(request)))?,
            None => {
                CollectionVersionRecord::sign(body, &signer).map_err(|e| refused(e.to_string()))?
            }
        };
        let (cid, bytes) = record.block().map_err(|e| refused(e.to_string()))?;
        put_version(&systemstore, &txn.blockstore()?, &record, &cid, &bytes).await
    }
}
