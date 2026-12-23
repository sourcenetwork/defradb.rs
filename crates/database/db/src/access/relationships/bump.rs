//! A collection's owner moves it to a later revision of its policy: a new
//! version of the collection on that revision, following the version in
//! force, and a bump operation naming it. The schema is unchanged: the
//! version record carries the revision, the definition stays the one in
//! force. Both are signed before the transaction that stores them.

use std::sync::Arc;

use acp::nac::NodePermission;
use acp::CollectionBumpInfo;
use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::body::{ActionBody, BumpBody};
use super::error::RelationshipError;
use super::judge::evaluate;
use super::materialize::in_force_of;
use super::prepare::prepare;
use super::record::record;
use super::store::{self, Stores};
use crate::collection::identity::{put_version, CollectionVersionRecord, VersionBody};
use crate::database::DB;
use crate::{DacPolicyError, DocAcpError};

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Bump `collection` to `revision` of its policy, or to the policy's
    /// current revision, as the identity acting in `context`, its owner.
    pub async fn bump_collection_as(
        self: &Arc<Self>,
        context: &RequestContext,
        collection: &str,
        revision: Option<&str>,
    ) -> crate::Result<CollectionBumpInfo> {
        self.check_node_access_as(context, NodePermission::DacPolicyAdd)
            .await?;
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let found = self
            .get_collection(collection)?
            .ok_or_else(|| DocAcpError::CollectionMissing(collection.to_owned()))?;
        let policy = found
            .schema()
            .policy
            .clone()
            .ok_or(DocAcpError::CollectionWithoutPolicy)?;
        let collection_id = found.collection_id().to_owned();
        let policy_id = policy.id.clone();

        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let judgement = evaluate(&stores, &policy_id).await?;
        let attested = self
            .record_publisher(context)
            .is_ok_and(|publisher| publisher.signer.did() != publisher.owner);
        let heads = store::writing_heads(&stores, &policy_id, attested).await?;
        drop(txn);
        let lookup = &judgement.lookup;
        let owner = lookup
            .collections
            .get(&collection_id)
            .map(|held| held.owner.clone())
            .ok_or(DocAcpError::CollectionWithoutPolicy)?;
        let publisher = self.record_publisher(context)?;
        if publisher.owner != owner {
            return Err(RelationshipError::NotCollectionOwner {
                collection: collection.to_owned(),
                owner,
                caller: publisher.owner,
            }
            .into());
        }
        let signer = publisher.signer;
        let chain = &lookup.policy;
        let target = match revision {
            Some(text) => text
                .parse::<Cid>()
                .map_err(|e| DacPolicyError::InvalidRevisionCid {
                    text: text.to_owned(),
                    reason: e.to_string(),
                })?,
            None => *chain.current(),
        };
        if !chain.revisions.contains_key(&target) {
            return Err(DacPolicyError::RevisionNotHeld {
                policy_id,
                revision: target.to_string(),
            }
            .into());
        }
        let Some(position) = chain.chain.position(&target) else {
            return Err(RelationshipError::BumpToVoid {
                collection: collection.to_owned(),
                revision: target.to_string(),
                policy_id,
            }
            .into());
        };
        let current = in_force_of(&judgement)
            .remove(&collection_id)
            .ok_or(DocAcpError::CollectionWithoutPolicy)?;
        if chain
            .chain
            .position(&current)
            .is_some_and(|at| at >= position)
        {
            return Err(RelationshipError::BumpNotForward {
                collection: collection.to_owned(),
                in_force: current.to_string(),
                policy_id,
            }
            .into());
        }
        let follows = lookup
            .version_chains
            .get(&collection_id)
            .and_then(|versions| versions.in_force().last().copied())
            .ok_or(DocAcpError::CollectionWithoutPolicy)?;
        let previous = &lookup.records[&follows];
        let definition = &chain.revisions[&target].body.definition;
        let document_policy = crate::access::dac::parse(definition).map_err(|reason| {
            DacPolicyError::RevisionRefused {
                policy_id: policy_id.clone(),
                reason,
            }
        })?;
        acp::policy_text::document_resource(&policy_id, &document_policy, &policy.resource_name)
            .map_err(|e| DacPolicyError::ResourceInterface(acp::Error::from(Box::new(e))))?;
        let record_body = VersionBody {
            follows: Some(follows),
            revision: target,
            ..previous.body.clone()
        };
        let version =
            CollectionVersionRecord::sign(record_body, &signer).map_err(DacPolicyError::from)?;
        let (version_cid, version_bytes) = version.block().map_err(DacPolicyError::from)?;
        let operation = prepare(
            &policy_id,
            &owner,
            ActionBody::Bump(BumpBody {
                collection: collection_id.clone(),
                version: version_cid,
            }),
            heads,
            &signer,
        )?;
        let operation_cid = operation.cid;
        let stored_policy = policy_id.clone();
        let node = self.node_did().map(|did| did.to_string());
        let requests = self.owed.requests.clone();
        self.transact_db(move |txn| {
            let (version, version_bytes, operation, policy_id, node) = (
                version.clone(),
                version_bytes.clone(),
                operation.clone(),
                stored_policy.clone(),
                node.clone(),
            );
            let requests = requests.clone();
            Box::pin(async move {
                let stores = Stores::of(&txn.systemstore()?);
                put_version(
                    &stores.systemstore,
                    &stores.blockstore,
                    &version,
                    &version_cid,
                    &version_bytes,
                )
                .await?;
                let recorded = record(
                    &stores,
                    &policy_id,
                    &[operation.blocks],
                    node.as_deref(),
                    Some(&requests),
                )
                .await?;
                if !recorded.judgement.valid(&operation.cid) {
                    return Err(RelationshipError::Refused {
                        policy_id,
                        author: operation.author,
                    }
                    .into());
                }
                Ok(())
            })
        })
        .await?;
        Ok(CollectionBumpInfo {
            collection: collection.to_owned(),
            version: version_cid.to_string(),
            revision: target.to_string(),
            operation: operation_cid.to_string(),
        })
    }
}
