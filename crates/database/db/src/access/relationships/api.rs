use std::sync::Arc;

use acp::nac::NodePermission;
use acp::RelationshipOperationInfo;
use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::error::RelationshipError;
use super::intake::OperationBlocks;
use super::judge::evaluate;
use super::record::record;
use super::store::{self, Stores};
use crate::database::DB;

/// What receiving operations did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReceivedOperations {
    /// The operations stored, waiting ones released by them included.
    pub stored: Vec<Cid>,
    /// The operations given that wait for their causal past.
    pub waiting: Vec<Cid>,
    /// The operations given that their own causal past does not authorize.
    pub refused: Vec<Cid>,
    /// The operations given that are wrong on their own and were not
    /// stored: each one's CID and why.
    pub rejected: Vec<(String, String)>,
}

impl<S> DB<S>
where
    S: Store,
{
    /// Whether the node's document relationships are a view of its policies'
    /// logs: its document ACP joins this database's transactions.
    pub fn relationships_logged(&self) -> bool {
        self.dac_policies
            .get()
            .is_some_and(|policies| policies.joins_transactions())
            && self
                .document_acp()
                .is_some_and(|provider| provider.supports_transactions())
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// The heads of `policy_id`'s relationship log an operation written now
    /// names, as committed now: refused operations are not built on, nor,
    /// unless the operation is itself `attested`, attested ones.
    pub async fn relationship_heads(
        &self,
        policy_id: &str,
        attested: bool,
    ) -> crate::Result<Vec<Cid>> {
        let txn = self.new_txn(true).await?;
        Ok(store::writing_heads(&Stores::of(&txn.systemstore()?), policy_id, attested).await?)
    }

    /// Take in operations of `policy_id` written elsewhere: each is checked
    /// for its shape and signatures, stored once the node holds its whole
    /// causal past or kept waiting until then, and the log is judged. An
    /// operation refused here is wrong on its own and nothing is stored; one
    /// its own past does not authorize is stored, marked refused.
    pub async fn receive_relationship_operations(
        self: &Arc<Self>,
        policy_id: &str,
        operations: Vec<OperationBlocks>,
    ) -> crate::Result<ReceivedOperations> {
        let policy_id = policy_id.to_owned();
        let requests = self.owed.requests.clone();
        self.transact_db(move |txn| {
            let (policy_id, operations) = (policy_id.clone(), operations.clone());
            let requests = requests.clone();
            Box::pin(async move {
                let stores = Stores::of(&txn.systemstore()?);
                let recorded =
                    record(&stores, &policy_id, &operations, None, Some(&requests)).await?;
                let refused = recorded
                    .given
                    .iter()
                    .filter(|cid| recorded.judgement.refused(cid))
                    .copied()
                    .collect();
                Ok(ReceivedOperations {
                    stored: recorded.stored,
                    waiting: recorded.waiting,
                    refused,
                    rejected: recorded.rejected,
                })
            })
        })
        .await
    }

    /// The blocks of the operation `cid` of `policy_id`, when the node holds
    /// it: what a peer is sent.
    pub async fn relationship_operation_blocks(
        &self,
        policy_id: &str,
        cid: &Cid,
    ) -> crate::Result<Option<OperationBlocks>> {
        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let Some(held) = store::held_one(&stores, policy_id, cid).await? else {
            return Ok(None);
        };
        let block = stores.blockstore.get(&cid.to_bytes()).await?;
        let document = stores.blockstore.get(&held.document.to_bytes()).await?;
        Ok(block
            .zip(document)
            .map(|(block, document)| OperationBlocks {
                block: block.to_vec(),
                document: document.to_vec(),
            }))
    }

    /// Every operation of `policy_id`'s relationship log the node holds,
    /// judged now, for a caller with `dac-status`.
    pub async fn relationship_operations_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Vec<RelationshipOperationInfo>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let judgement = evaluate(&stores, policy_id).await?;
        Ok(super::info::infos(&judgement))
    }

    /// Every operation of `policy_id` the node holds back until its causal
    /// past arrives, for a caller with `dac-status`.
    pub async fn waiting_relationship_operations_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Vec<acp::WaitingOperationInfo>> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let waiting = store::waiting(&stores, policy_id).await?;
        Ok(super::info::waiting_infos(&waiting))
    }

    /// The tuples and owners `policy_id`'s valid operations give now, for a
    /// caller with `dac-status`.
    pub async fn relationship_view_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<acp::RelationshipView> {
        self.check_node_access_as(context, NodePermission::DacStatus)
            .await?;
        let txn = self.new_txn(true).await?;
        let stores = Stores::of(&txn.systemstore()?);
        let judgement = evaluate(&stores, policy_id).await?;
        Ok(super::info::view(policy_id, &judgement)?)
    }
}

impl<S> DB<S>
where
    S: Store,
{
    /// Bind the document `doc_id` of `policy_id` to `creator`, the signer of
    /// its first block received from a peer, in the transaction of
    /// `systemstore`, keeping the collection and links the block fixes; a
    /// create of it that waited for the block is then taken in.
    pub(crate) async fn bind_received_first_block(
        &self,
        systemstore: &datastore::NamespaceView,
        policy_id: &str,
        doc_id: &str,
        creator: &str,
        collection_id: &str,
        links: &[acp::DerivedRelationship],
    ) -> std::result::Result<(), RelationshipError> {
        let stores = Stores::of(systemstore);
        super::created::bind_first_block(
            &stores,
            policy_id,
            doc_id,
            creator,
            &super::created::Created::new(collection_id, links),
        )
        .await?;
        record(&stores, policy_id, &[], None, Some(&self.owed.requests)).await?;
        Ok(())
    }
}

/// Every operation of `policy_id` the node holds outside the causal past of
/// `known`, the heads a peer sent, with its blocks, parents before children.
/// A head the node does not hold reaches nothing.
pub(crate) async fn operations_beyond(
    stores: &Stores,
    policy_id: &str,
    known: &[Cid],
) -> std::result::Result<Vec<(Cid, OperationBlocks)>, RelationshipError> {
    let held = store::held(stores, policy_id).await?;
    let parents: rapidhash::RapidHashMap<Cid, Vec<Cid>> = held
        .iter()
        .map(|(cid, op)| (*cid, op.parents.clone()))
        .collect();
    let mut reached = rapidhash::RapidHashSet::default();
    let mut pending: Vec<Cid> = known.to_vec();
    while let Some(cid) = pending.pop() {
        let Some(above) = parents.get(&cid) else {
            continue;
        };
        if reached.insert(cid) {
            pending.extend(above.iter().copied());
        }
    }
    let mut beyond: Vec<(Cid, super::HeldOperation)> = held
        .into_iter()
        .filter(|(cid, _)| !reached.contains(cid))
        .collect();
    beyond.sort_by(|(a, x), (b, y)| (x.height, a).cmp(&(y.height, b)));
    let mut operations = Vec::with_capacity(beyond.len());
    for (cid, op) in beyond {
        let block = stores
            .blockstore
            .get(&cid.to_bytes())
            .await
            .map_err(super::error::store)?;
        let document = stores
            .blockstore
            .get(&op.document.to_bytes())
            .await
            .map_err(super::error::store)?;
        if let (Some(block), Some(document)) = (block, document) {
            operations.push((
                cid,
                OperationBlocks {
                    block: block.to_vec(),
                    document: document.to_vec(),
                },
            ));
        }
    }
    Ok(operations)
}

/// The heads of `policy_id`'s log, in CID order.
pub(crate) async fn log_heads(
    stores: &Stores,
    policy_id: &str,
) -> std::result::Result<Vec<Cid>, RelationshipError> {
    store::heads(stores, policy_id).await
}

/// Which of `cids` the node does not hold as operations of `policy_id`.
pub(crate) async fn missing_operations(
    stores: &Stores,
    policy_id: &str,
    cids: &[Cid],
) -> std::result::Result<Vec<Cid>, RelationshipError> {
    let mut missing = Vec::new();
    for cid in cids {
        if store::held_one(stores, policy_id, cid).await?.is_none() {
            missing.push(*cid);
        }
    }
    Ok(missing)
}

impl RelationshipError {
    /// Whether the rules refused or voided a local operation.
    pub fn is_refusal(&self) -> bool {
        matches!(
            self,
            Self::Refused { .. } | Self::Void { .. } | Self::CreateRefused { .. }
        )
    }
}
