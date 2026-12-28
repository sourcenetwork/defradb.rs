//! A document policy exchanged between nodes: its revisions, the version
//! records of its collections and its relationship log, as a node sends them
//! to a peer that uses the policy and takes them in from one.
//!
//! Taking them in checks each record on its own (signature, owner, the
//! policy it names) and stores it once what it follows is held; a record
//! signed by anyone but the owner it names, as a node attesting for a caller
//! does, is refused. Operations go through the log's own intake. A fork in
//! the revisions or the versions is stored, both sides, and settled by the
//! fork rule wherever the chain is read.

mod bundle;
mod error;
mod intake;
mod take_in;

pub use bundle::{BundledOperation, PolicyBundle, ReceivedBundle};
pub use error::ExchangeError;

use cid::Cid;
use storage::corekv::Store;

use crate::access::dac::revision::{held_chain, holds_policy};
use crate::access::relationships::{
    first_block_of, log_heads, operations_beyond, ActionBody, OperationDocument, Stores,
};
use crate::collection::identity::{held_versions, policy_collections};
use crate::database::DB;
use crate::{Error, Result};

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The policies the node's collections use whose relationships are a
    /// log: what it exchanges with its peers.
    pub fn exchanged_policies(&self) -> Vec<String> {
        if !self.relationships_logged() {
            return Vec::new();
        }
        let mut policies: Vec<String> = self.collections.peek(|cache| {
            cache
                .names()
                .filter_map(|name| cache.get(name))
                .filter_map(|collection| collection.schema().policy.as_ref())
                .map(|policy| policy.id.clone())
                .collect()
        });
        policies.sort();
        policies.dedup();
        policies
    }

    /// Refuses a peer's bundle of `policy_id` when none of the node's
    /// collections uses the policy: the node takes nothing of it.
    pub fn check_exchanged_policy(&self, policy_id: &str) -> Result<()> {
        if self.exchanged_policies().iter().any(|id| id == policy_id) {
            return Ok(());
        }
        Err(ExchangeError::PolicyNotUsed(policy_id.to_owned()).into())
    }

    /// The IDs of the node's collections under `policy_id`.
    pub fn policy_collection_ids(&self, policy_id: &str) -> Vec<String> {
        self.collections.peek(|cache| {
            cache
                .names()
                .filter_map(|name| cache.get(name))
                .filter(|collection| {
                    collection
                        .schema()
                        .policy
                        .as_ref()
                        .is_some_and(|policy| policy.id == policy_id)
                })
                .map(|collection| collection.collection_id().to_owned())
                .collect()
        })
    }

    /// Why each of `collections` (every collection with a policy when it is
    /// empty) can never reach a peer, when that is known already: its
    /// policy's genesis is attested, signed by this node for an owner whose
    /// key it did not hold, and peers take only revisions their owner signed.
    pub async fn unreplicable(&self, collections: &[String]) -> Result<Vec<String>> {
        let chosen: Vec<_> = self.collections.peek(|cache| {
            cache
                .names()
                .filter(|name| collections.is_empty() || collections.iter().any(|c| c == *name))
                .filter_map(|name| cache.get(name).cloned())
                .collect()
        });
        let txn = self.new_txn(true).await?;
        let (systemstore, blockstore) = (txn.systemstore()?, txn.blockstore()?);
        let mut reasons = Vec::new();
        for collection in chosen {
            let Some(policy_id) = self.judged_policy(&collection) else {
                continue;
            };
            let name = collection.name().to_owned();
            if let Some(chain) = held_chain(&systemstore, &blockstore, &policy_id).await? {
                let genesis = &chain.revisions[&chain.genesis];
                let signer = genesis.signer().map_err(|e| Error::Other(e.to_string()))?;
                if signer != genesis.body.owner {
                    reasons.push(format!(
                        "collection {name} cannot be replicated: the genesis of its policy {policy_id} names {} as its owner but is signed by {signer}, and peers take only records their owner signed; publish the policy signed by its owner (defradb client acp document policy create --sign) and define the collection under it",
                        genesis.body.owner
                    ));
                }
            }
        }
        let _ = txn.discard();
        Ok(reasons)
    }

    /// How many blocks received from peers this node held back until their
    /// policy's revisions, operations or document create arrived.
    pub fn access_waits(&self) -> u64 {
        self.access_waits.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// The policy of the collection `collection_id`, when the node exchanges
    /// its log.
    pub fn exchanged_policy_of(&self, collection_id: &str) -> Option<String> {
        let collection = self
            .collections
            .peek(|cache| cache.by_id(collection_id).cloned())?;
        self.judged_policy(&collection)
    }

    /// The heads of `policy_id`'s log, as committed now.
    pub async fn policy_log_heads(&self, policy_id: &str) -> Result<Vec<Cid>> {
        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let heads = log_heads(&stores, policy_id).await;
        let _ = txn.discard();
        heads.map_err(|e| Error::Other(e.to_string()))
    }

    /// What the node sends a peer that uses `policy_id` and whose log has
    /// the heads `known`: every revision and version record it holds, and
    /// the operations those heads do not reach. `None` when the node holds
    /// no revision of the policy.
    pub async fn policy_bundle(
        &self,
        policy_id: &str,
        known: &[Cid],
    ) -> Result<Option<PolicyBundle>> {
        let txn = self.new_txn(true).await?;
        let systemstore = txn.systemstore()?;
        let blockstore = txn.blockstore()?;
        if !holds_policy(&systemstore, policy_id).await? {
            let _ = txn.discard();
            return Ok(None);
        }
        let raw = |cid: Cid| {
            let blockstore = blockstore.clone();
            async move {
                blockstore
                    .get(&cid.to_bytes())
                    .await
                    .map_err(Error::from)
                    .map(|bytes| bytes.map(|bytes| serde_bytes::ByteBuf::from(bytes.to_vec())))
            }
        };
        let mut bundle = PolicyBundle {
            policy_id: policy_id.to_owned(),
            ..PolicyBundle::default()
        };
        if let Some(chain) = held_chain(&systemstore, &blockstore, policy_id).await? {
            let mut cids: Vec<Cid> = chain.revisions.keys().copied().collect();
            cids.sort();
            for cid in cids {
                bundle.revisions.extend(raw(cid).await?);
            }
        }
        for collection in policy_collections(&systemstore, policy_id).await? {
            let mut cids: Vec<Cid> = held_versions(&systemstore, &blockstore, &collection)
                .await?
                .into_keys()
                .collect();
            cids.sort();
            for cid in cids {
                bundle.versions.extend(raw(cid).await?);
            }
        }
        let stores = Stores::of(&systemstore);
        let other =
            |e: crate::access::relationships::RelationshipError| Error::Other(e.to_string());
        for (_, blocks) in operations_beyond(&stores, policy_id, known)
            .await
            .map_err(other)?
        {
            if let Ok(document) = OperationDocument::decode(&blocks.document) {
                if let ActionBody::Create(create) = &document.body.action {
                    if let Some(first) = first_block_of(&stores, policy_id, &create.object)
                        .await
                        .map_err(other)?
                    {
                        bundle.first_blocks.push(first);
                    }
                }
            }
            bundle.operations.push(BundledOperation {
                block: blocks.block,
                document: blocks.document,
            });
        }
        bundle.heads = log_heads(&stores, policy_id).await.map_err(other)?;
        let _ = txn.discard();
        Ok(Some(bundle))
    }
}
