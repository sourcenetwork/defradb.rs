//! Publishing a policy revision: the genesis when a policy is added, a later
//! revision when its owner revises it. Everything outside the store (the
//! checks, the signature) is done before the transaction, which only writes
//! the revision's block and index entry, and for a genesis the policy's
//! record.

use std::sync::Arc;

use acp::policy_text::{self, Policy as DocumentPolicy};
use cid::Cid;
use defra_core::RequestContext;
use storage::corekv::Store;

use super::error::DacPolicyError;
use super::revision::{
    held_chain, policy_id, put_revision, PolicyChain, PolicyRevision, RevisionBody,
};
use crate::access::authorship::Publisher;
use crate::access::signed::Signer;
use crate::database::DB;
use crate::Error;

impl<S> DB<S>
where
    S: Store,
{
    /// Who publishes a record a request in `context` publishes: the caller
    /// owns it, signing with its own key or attested by the node's
    /// ([`crate::access::authorship`]).
    pub(crate) fn record_publisher(
        &self,
        context: &RequestContext,
    ) -> Result<Publisher, DacPolicyError> {
        self.publisher(context).map_err(|_| {
            DacPolicyError::NoSigner(context.identity().unwrap_or("the caller").to_owned())
        })
    }

    /// The key a relationship operation written in `context` is signed with:
    /// the acting identity's own when it signs here, and otherwise the
    /// node's, which attests that the authenticated caller is the author. A
    /// remote signer is never asked: it signs only what it approved (a
    /// client's own create graph), and nothing remote is reached for an
    /// operation recorded in a transaction.
    pub(crate) fn relationship_signer(
        &self,
        context: &RequestContext,
    ) -> Result<Signer, DacPolicyError> {
        let node = self.node_did().map(|did| did.to_string());
        Signer::resolve(context, node.as_deref())
            .filter(Signer::is_local)
            .or_else(|| {
                self.node_identity()
                    .and_then(|identity| Signer::from_identity(&identity))
            })
            .ok_or_else(|| {
                DacPolicyError::NoSigner(context.identity().unwrap_or("the caller").to_owned())
            })
    }
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Sign the genesis defined by the text `definition` with the owner's
    /// `nonce`, and store it with the policy's record. The policy's ID is the
    /// one derived from the genesis.
    pub(super) async fn publish_genesis(
        self: &Arc<Self>,
        context: &RequestContext,
        definition: &str,
        nonce: &str,
    ) -> Result<String, DacPolicyError> {
        let publisher = self.record_publisher(context)?;
        let genesis = PolicyRevision::sign(
            RevisionBody::genesis(&publisher.owner, nonce, definition),
            &publisher.signer,
        )?;
        let (cid, bytes) = genesis.block()?;
        let id = policy_id(&cid, nonce);
        self.store_genesis(&id, cid, bytes, definition).await?;
        Ok(id)
    }

    /// Store the genesis `cid`, encoded as `bytes`, of policy `id` defined
    /// by `definition`, with the policy's record.
    pub(super) async fn store_genesis(
        self: &Arc<Self>,
        id: &str,
        cid: Cid,
        bytes: Vec<u8>,
        definition: &str,
    ) -> Result<(), DacPolicyError> {
        self.dac_policies().ok_or(DacPolicyError::AcpNotAvailable)?;
        let definition = definition.to_owned();
        let policy = id.to_owned();
        self.transact_db(move |txn| {
            let (policy, bytes, definition) = (policy.clone(), bytes.clone(), definition.clone());
            Box::pin(async move {
                put_revision(
                    &txn.systemstore()?,
                    &txn.blockstore()?,
                    &policy,
                    &cid,
                    &bytes,
                )
                .await?;
                acp::zanzibar::store::TransactionZanzibarStore::new(txn.acpstore()?)
                    .keep_dac_policy(&policy, &definition)
                    .await
                    .map_err(|e| Error::Other(e.to_string()))
            })
        })
        .await?;
        Ok(())
    }

    /// The revisions of `policy_id` the node holds, settled by the fork rule.
    pub async fn policy_chain(&self, policy_id: &str) -> crate::Result<Option<PolicyChain>> {
        let txn = self.new_txn(true).await?;
        held_chain(&txn.systemstore()?, &txn.blockstore()?, policy_id).await
    }

    /// Publish `definition` as a revision of `policy_id` following `follows`,
    /// or the current revision; its CID.
    pub(super) async fn publish_revision(
        self: &Arc<Self>,
        context: &RequestContext,
        policy_id: &str,
        follows: Option<&str>,
        definition: &str,
        parsed: &DocumentPolicy,
    ) -> Result<Cid, DacPolicyError> {
        let chain = self
            .policy_chain(policy_id)
            .await?
            .ok_or_else(|| DacPolicyError::PolicyNotHeld(policy_id.to_owned()))?;
        let publisher = self.record_publisher(context)?;
        if publisher.owner != chain.owner() {
            return Err(DacPolicyError::NotPolicyOwner {
                policy_id: policy_id.to_owned(),
                owner: chain.owner().to_owned(),
                caller: publisher.owner,
            });
        }
        let follows = match follows {
            Some(text) => text
                .parse::<Cid>()
                .map_err(|e| DacPolicyError::InvalidRevisionCid {
                    text: text.to_owned(),
                    reason: e.to_string(),
                })?,
            None => *chain.current(),
        };
        let history = chain
            .history(&follows)
            .ok_or_else(|| DacPolicyError::RevisionNotHeld {
                policy_id: policy_id.to_owned(),
                revision: follows.to_string(),
            })?;
        if chain.chain.void().contains(&follows) {
            return Err(DacPolicyError::FollowsVoid {
                policy_id: policy_id.to_owned(),
                revision: follows.to_string(),
            });
        }
        check_against(policy_id, &history, parsed)?;
        let revision = PolicyRevision::sign(
            RevisionBody::following(policy_id, follows, &publisher.owner, definition),
            &publisher.signer,
        )?;
        let (cid, bytes) = revision.block()?;
        self.store_revision(policy_id, cid, bytes).await?;
        Ok(cid)
    }

    /// Store the revision `cid`, encoded as `bytes`, of `policy_id`; a
    /// revision that wins a fork against one already followed undoes the
    /// bumps to the losing side, here as on a peer.
    pub(super) async fn store_revision(
        self: &Arc<Self>,
        policy_id: &str,
        cid: Cid,
        bytes: Vec<u8>,
    ) -> Result<(), DacPolicyError> {
        let policy_id = policy_id.to_owned();
        let requests = self.owed.requests.clone();
        self.transact_db(move |txn| {
            let (policy_id, bytes, requests) = (policy_id.clone(), bytes.clone(), requests.clone());
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let stores = crate::access::relationships::Stores::of(&systemstore);
                let before = crate::access::relationships::records_of(&stores, &policy_id)
                    .await
                    .map_err(|e| crate::Error::Other(e.to_string()))?;
                put_revision(&systemstore, &txn.blockstore()?, &policy_id, &cid, &bytes).await?;
                crate::access::relationships::records_stored(
                    &stores,
                    &policy_id,
                    before.as_ref(),
                    Some(&requests),
                )
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?;
                Ok(())
            })
        })
        .await?;
        Ok(())
    }
}

/// Check `parsed` as a revision following `history`, the genesis first.
fn check_against(
    policy_id: &str,
    history: &[&PolicyRevision],
    parsed: &DocumentPolicy,
) -> Result<(), DacPolicyError> {
    let refused = |reason: String| DacPolicyError::RevisionRefused {
        policy_id: policy_id.to_owned(),
        reason,
    };
    let earlier: Vec<DocumentPolicy> = history
        .iter()
        .map(|revision| super::parse(&revision.body.definition))
        .collect::<Result<_, _>>()
        .map_err(refused)?;
    let earlier: Vec<&DocumentPolicy> = earlier.iter().collect();
    policy_text::check_revision(&earlier, parsed).map_err(|e| refused(e.to_string()))
}
