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
    type BlockId = Cid;
}

/// What judging a policy's relationship log reads besides the log: the
/// revisions in force, each collection version a bump can name with the
/// position of its revision on that chain, and the collections with their
/// owner, resource and starting revision.
pub struct PolicyLookup {
    pub policy: PolicyChain,
    /// Version record CID to the position of its revision on the chain in
    /// force, for each version in force. A version on a void revision is
    /// never in force.
    pub versions: BTreeMap<Cid, usize>,
    pub collections: BTreeMap<String, Collection<AcpDomain>>,
    /// Each collection's accepted versions, settled by the fork rule: those
    /// on a revision in force and following only such versions.
    pub version_chains: BTreeMap<String, Chain<Cid>>,
    /// Every version record of the policy's collections, by CID.
    pub records: BTreeMap<Cid, super::CollectionVersionRecord>,
}

impl PolicyLookup {
    /// The relationship log's context: the management graph of each revision
    /// in force, the versions and the collections.
    pub fn context(&self) -> Result<Context<AcpDomain>> {
        let mut revisions = Vec::new();
        for cid in self.policy.chain.in_force() {
            revisions.push(management(
                cid,
                &self.policy.revisions[cid].body.definition,
            )?);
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
        lookup_in(&txn.systemstore()?, &txn.blockstore()?, policy_id).await
    }
}

/// The lookup of `policy_id` as the transaction of `systemstore` and
/// `blockstore` reads it, without validation: revisions and versions are
/// never changed or removed.
pub(crate) async fn lookup_in(
    systemstore: &datastore::NamespaceView,
    blockstore: &datastore::NamespaceView,
    policy_id: &str,
) -> Result<Option<PolicyLookup>> {
    let Some(policy) = held_chain(systemstore, blockstore, policy_id).await? else {
        return Ok(None);
    };
    let mut lookup = PolicyLookup {
        policy,
        versions: BTreeMap::new(),
        collections: BTreeMap::new(),
        version_chains: BTreeMap::new(),
        records: BTreeMap::new(),
    };
    for collection_id in policy_collections(systemstore, policy_id).await? {
        let records = held_versions(systemstore, blockstore, &collection_id).await?;
        // A version on a revision that lost a fork is kept, as the evidence
        // of the fork, but is not accepted: it takes no part in the fork
        // rule of the collection's versions, and what follows it is detached.
        let accepted = |record: &super::CollectionVersionRecord| {
            lookup
                .policy
                .chain
                .position(&record.body.revision)
                .is_some()
        };
        let Some((first_cid, first)) = records
            .iter()
            .filter(|(_, record)| record.body.follows.is_none() && accepted(record))
            .min_by_key(|(cid, _)| **cid)
        else {
            continue;
        };
        let chain = Chain::settle(
            first_cid,
            records
                .iter()
                .filter(|(_, record)| accepted(record))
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
        for (cid, record) in records {
            lookup.records.insert(cid, record);
        }
        lookup.version_chains.insert(collection_id, chain);
    }
    Ok(Some(lookup))
}

/// The management graph of the revision `cid`, whose text is `definition`.
/// A revision never changes, so each is parsed once per process.
fn management(cid: &Cid, definition: &str) -> Result<relationship_log::Revision> {
    static PARSED: regolith::sync::OnceCell<
        regolith::sync::HopscotchMap<
            Cid,
            std::sync::Arc<relationship_log::Revision>,
            rapidhash::fast::RandomState,
        >,
    > = regolith::sync::OnceCell::new();
    let parsed = PARSED.get_or_init_racy(|| {
        regolith::sync::HopscotchMap::with_hasher(rapidhash::fast::RandomState::default())
    });
    if let Some(revision) = parsed.get(cid) {
        return Ok(revision.as_ref().clone());
    }
    let policy = crate::access::dac::parse(definition).map_err(Error::Other)?;
    let revision =
        acp::policy_shape::management_revision(&policy).map_err(|e| Error::Other(e.to_string()))?;
    Ok(parsed
        .get_or_insert(*cid, std::sync::Arc::new(revision))
        .as_ref()
        .clone())
}
