use cid::Cid;
use defra_core::RequestContext;
use rapidhash::{HashMapExt as _, RapidHashMap};
use schema::CollectionVersion;
use storage::corekv::Store;

use query::prepared::{PreparedInputMemo, PreparedInputRequest};

use super::{CollectionVersionRecord, VersionBody};
use crate::access::authorship::Publisher;
use crate::access::dac::revision::{held_chain, held_policies, PolicyChain};
use crate::collection::ops::add::AddCollectionError;
use crate::database::DB;

/// What defining collections with a policy needs before the SDL is parsed:
/// who signs them, and every policy the node holds with its revisions.
pub(crate) struct PolicyIdentity {
    /// The node runs document ACP; without it a policy binds nothing.
    enabled: bool,
    publisher: Option<Publisher>,
    chains: RapidHashMap<String, PolicyChain>,
}

/// The signed first version of a collection with a policy, ready to store.
pub(crate) struct SignedVersion {
    pub(crate) record: CollectionVersionRecord,
    pub(crate) cid: Cid,
    pub(crate) bytes: Vec<u8>,
    /// The policy's genesis, whose definition the engine holds until a
    /// collection of the policy pins another.
    pub(crate) genesis: Cid,
    /// The definition of the revision the version is on.
    pub(crate) definition: String,
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The publisher and the policies collections defined in `context` are
    /// bound to; empty without document ACP, where a policy binds nothing.
    pub(crate) async fn policy_identity(
        &self,
        context: &RequestContext,
    ) -> crate::Result<PolicyIdentity> {
        let mut chains = RapidHashMap::new();
        if self.dac_policies().is_none() {
            return Ok(PolicyIdentity {
                enabled: false,
                publisher: None,
                chains,
            });
        }
        let txn = self.new_txn(true).await?;
        let (systemstore, blockstore) = (txn.systemstore()?, txn.blockstore()?);
        for policy_id in held_policies(&systemstore).await? {
            if let Some(chain) = held_chain(&systemstore, &blockstore, &policy_id).await? {
                chains.insert(policy_id, chain);
            }
        }
        let publisher = self.record_publisher(context).ok();
        Ok(PolicyIdentity {
            enabled: true,
            publisher,
            chains,
        })
    }
}

impl PolicyIdentity {
    /// The DID that owns the collections with a policy defined now: the
    /// caller, or the node for a request with no identity.
    pub(crate) fn owner(&self) -> Option<String> {
        self.publisher
            .as_ref()
            .map(|publisher| publisher.owner.clone())
    }

    /// The current revision of each policy, by ID.
    pub(crate) fn current_revisions(&self) -> RapidHashMap<String, String> {
        self.chains
            .iter()
            .map(|(id, chain)| (id.clone(), chain.current().to_string()))
            .collect()
    }

    /// The policy the engine reads for `policy_id` at `revision`, built from
    /// that revision's definition.
    pub(crate) fn revision_policy(
        &self,
        policy_id: &str,
        revision: &Cid,
    ) -> Result<acp::Policy, AddCollectionError> {
        let held = self
            .chains
            .get(policy_id)
            .and_then(|chain| chain.revisions.get(revision))
            .ok_or_else(|| {
                AddCollectionError::Policy(format!(
                    "policy {policy_id} has no revision {revision} on this node"
                ))
            })?;
        let parsed =
            crate::access::dac::parse(&held.body.definition).map_err(AddCollectionError::Policy)?;
        let mut policy = acp::policy_yaml::build_policy(&parsed, 0)
            .map_err(|e| AddCollectionError::Policy(format!("invalid policy: {e}")))?;
        policy.id = policy_id.to_owned();
        Ok(policy)
    }

    /// Check every collection with a policy in `collections`, and sign its
    /// first version as its owner.
    pub(crate) fn sign_first_versions(
        &self,
        collections: &[CollectionVersion],
    ) -> Result<Vec<SignedVersion>, AddCollectionError> {
        self.sign_first_versions_with(collections, None)
            .map(|signed| signed.unwrap_or_default())
    }

    /// [`Self::sign_first_versions`] with the signatures `memo` holds, for a
    /// definition made inside a transaction; the request for one it lacks,
    /// for the caller to sign outside the transaction and run again.
    pub(crate) fn sign_first_versions_prepared(
        &self,
        collections: &[CollectionVersion],
        memo: &PreparedInputMemo,
    ) -> Result<Result<Vec<SignedVersion>, PreparedInputRequest>, AddCollectionError> {
        self.sign_first_versions_with(collections, Some(memo))
    }

    fn sign_first_versions_with(
        &self,
        collections: &[CollectionVersion],
        memo: Option<&PreparedInputMemo>,
    ) -> Result<Result<Vec<SignedVersion>, PreparedInputRequest>, AddCollectionError> {
        let mut signed = Vec::new();
        let mut missing = None;
        if !self.enabled {
            return Ok(Ok(signed));
        }
        for collection in collections {
            let Some(policy) = &collection.policy else {
                continue;
            };
            if collection.is_branchable {
                return Err(AddCollectionError::Policy(format!(
                    "a branchable collection cannot have a policy for now. Collection: {}",
                    collection.name
                )));
            }
            let Some(chain) = self.chains.get(&policy.id) else {
                return Err(AddCollectionError::Policy(format!(
                    "policyID specified does not exist with acp. PolicyID: {}",
                    policy.id
                )));
            };
            let Some(publisher) = &self.publisher else {
                return Err(AddCollectionError::Policy(format!(
                    "a collection with a policy must be signed by its owner, but the node holds no key for the caller and has no identity of its own. Collection: {}",
                    collection.name
                )));
            };
            let text = policy.revision.clone().unwrap_or_default();
            let revision: Cid = text.parse().map_err(|e| {
                AddCollectionError::Policy(format!(
                    "invalid policy revision '{text}' of collection {}: {e}",
                    collection.name
                ))
            })?;
            if chain.chain.position(&revision).is_none() {
                let why = if chain.chain.void().contains(&revision) {
                    "which lost a fork"
                } else {
                    "which this node does not hold"
                };
                return Err(AddCollectionError::Policy(format!(
                    "collection {} starts on revision {revision} of policy {}, {why}",
                    collection.name, policy.id
                )));
            }
            if revision != chain.genesis {
                acp::validate_resource_interface(
                    &policy.id,
                    &policy.resource_name,
                    Some(&self.revision_policy(&policy.id, &revision)?),
                )
                .map_err(|e| AddCollectionError::Policy(e.to_string()))?;
            }
            let body = VersionBody {
                collection: collection.collection_id.clone(),
                version: collection.version_id.clone(),
                policy: policy.id.clone(),
                resource: policy.resource_name.clone(),
                revision,
                follows: None,
                owner: publisher.owner.clone(),
            };
            let record = match memo {
                Some(memo) => {
                    match CollectionVersionRecord::sign_prepared(body, &publisher.signer, memo)
                        .map_err(|e| AddCollectionError::Policy(e.to_string()))?
                    {
                        Ok(record) => record,
                        Err(request) => {
                            missing.get_or_insert(request);
                            continue;
                        }
                    }
                }
                None => CollectionVersionRecord::sign(body, &publisher.signer)
                    .map_err(|e| AddCollectionError::Policy(e.to_string()))?,
            };
            let (cid, bytes) = record
                .block()
                .map_err(|e| AddCollectionError::Policy(e.to_string()))?;
            signed.push(SignedVersion {
                definition: chain.revisions[&revision].body.definition.clone(),
                genesis: chain.genesis,
                record,
                cid,
                bytes,
            });
        }
        // Every miss was noted as wanted, so one wave answers them all.
        Ok(match missing {
            Some(request) => Err(request),
            None => Ok(signed),
        })
    }
}
