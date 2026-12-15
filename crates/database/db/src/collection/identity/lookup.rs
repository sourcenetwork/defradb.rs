use std::collections::BTreeMap;

use cid::Cid;
use relationship_log::{Chain, Collection, Context, Domain};
use storage::corekv::Store;

use super::store::{held_versions, policy_collections};
use crate::access::dac::revision::{held_chain, PolicyChain};
use crate::database::DB;
use crate::{Error, Result};

/// The types the relationship log of a policy is written in: operations and
/// versions are CIDs, actors DIDs, objects collection and document IDs.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct AcpDomain;

impl Domain for AcpDomain {
    type OpId = Cid;
    type Actor = String;
    type Object = String;
    type Version = Cid;
}

/// What judging a policy's relationship log reads besides the log: the
/// revisions in force, each collection version a bump can name with the
/// position of its revision on that chain, and the collections with their
/// owner, resource and starting revision.
pub struct PolicyLookup {
    pub policy: PolicyChain,
    /// Version record CID to the position of its revision on the chain in
    /// force. A version in force whose revision is void is absent.
    pub versions: BTreeMap<Cid, usize>,
    pub collections: BTreeMap<String, Collection<AcpDomain>>,
    /// Each collection's versions, settled by the fork rule.
    pub version_chains: BTreeMap<String, Chain<Cid>>,
}

impl PolicyLookup {
    /// The relationship log's context: the management graph of each revision
    /// in force, the versions and the collections.
    pub fn context(&self) -> Result<Context<AcpDomain>> {
        let mut revisions = Vec::new();
        for cid in self.policy.chain.in_force() {
            let definition = &self.policy.revisions[cid].body.definition;
            let parsed = crate::access::dac::parse(definition).map_err(Error::Other)?;
            let revision = acp::policy_shape::management_revision(&parsed)
                .map_err(|e| Error::Other(e.to_string()))?;
            revisions.push(revision);
        }
        let mut context = Context::new(revisions);
        for (version, position) in &self.versions {
            context = context
                .with_version(*version, *position)
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        for (id, collection) in &self.collections {
            context = context
                .with_collection(id.clone(), collection.clone())
                .map_err(|e| Error::Other(e.to_string()))?;
        }
        Ok(context)
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The lookup of `policy_id`; `None` when the node holds no genesis of it.
    pub async fn policy_lookup(&self, policy_id: &str) -> Result<Option<PolicyLookup>> {
        let txn = self.new_txn(true).await?;
        let (systemstore, blockstore) = (txn.systemstore()?, txn.blockstore()?);
        let Some(policy) = held_chain(&systemstore, &blockstore, policy_id).await? else {
            return Ok(None);
        };
        let mut lookup = PolicyLookup {
            policy,
            versions: BTreeMap::new(),
            collections: BTreeMap::new(),
            version_chains: BTreeMap::new(),
        };
        for collection_id in policy_collections(&systemstore, policy_id).await? {
            let records = held_versions(&systemstore, &blockstore, &collection_id).await?;
            let Some((first_cid, first)) = records
                .iter()
                .filter(|(_, record)| record.body.follows.is_none())
                .min_by_key(|(cid, _)| **cid)
            else {
                continue;
            };
            let chain = Chain::settle(
                first_cid,
                records
                    .iter()
                    .map(|(cid, record)| (*cid, record.body.follows)),
            );
            let Some(start) = lookup.policy.chain.position(&first.body.revision) else {
                continue;
            };
            for version in chain.in_force() {
                let revision = &records[version].body.revision;
                if let Some(position) = lookup.policy.chain.position(revision) {
                    lookup.versions.insert(*version, position);
                }
            }
            lookup.collections.insert(
                collection_id.clone(),
                Collection {
                    owner: first.body.owner.clone(),
                    resource: first.body.resource.clone(),
                    start,
                },
            );
            lookup.version_chains.insert(collection_id, chain);
        }
        Ok(Some(lookup))
    }
}
