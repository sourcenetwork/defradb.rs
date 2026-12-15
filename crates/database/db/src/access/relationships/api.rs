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
    /// names, as committed now: refused operations are not built on.
    pub async fn relationship_heads(&self, policy_id: &str) -> crate::Result<Vec<Cid>> {
        let txn = self.new_txn(true).await?;
        Ok(store::writing_heads(&Stores::of(&txn.systemstore()?), policy_id).await?)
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
