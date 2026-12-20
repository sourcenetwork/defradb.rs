//! Application-owned view attempts, resolved by exact submission on the admitted term.

use acp::{
    AcpObject, AppAttemptId, VeraRegistrationReceipt, ViewRegistrationHandoff,
    ViewRegistrationLookup, ViewRegistrationPermit,
};
use alloy_primitives::{Bytes, B256};
use regolith::sync::OwnedMutexGuard;

use super::submission::{rejected, Note};
use super::{
    policy_cmd, registration_list, NativeWorker, ProviderError, VeraRsProvider, ACP_ADDRESS,
};
use crate::vera_rs::receipt_wait::Start;
use crate::vera_rs::worker::BoundPreparation;

fn unavailable(cause: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("bound view registration: {cause}"))
}

fn calldata(token: &str, objects: &[AcpObject<'_>]) -> crate::Result<Bytes> {
    if let [object] = objects {
        let command = policy_cmd::typed(&crate::PolicyCommand {
            policy_id: object.policy_id,
            resource: object.resource,
            object_id: object.object_id,
            action: crate::PolicyAction::register(object.relationships),
        })?;
        Ok(policy_cmd::calldata(token, object.policy_id, &command)?)
    } else {
        registration_list::calldata(token, objects)
    }
}

impl VeraRsProvider {
    pub(super) async fn send_bound_registration(
        &self,
        token: &str,
        objects: &[AcpObject<'_>],
        permit: ViewRegistrationPermit,
    ) -> (crate::Result<()>, Option<ViewRegistrationHandoff>) {
        match self
            .confirm_bound_registration(token, objects, permit)
            .await
        {
            Ok((handoff, result)) => (result, Some(handoff)),
            Err(error) => (Err(error), None),
        }
    }

    async fn confirm_bound_registration(
        &self,
        token: &str,
        objects: &[AcpObject<'_>],
        permit: ViewRegistrationPermit,
    ) -> crate::Result<(ViewRegistrationHandoff, crate::Result<()>)> {
        let data = calldata(token, objects)?;
        let mut worker = self.locked_worker().await?;
        worker.require_journal(permit.journal)?;
        if !worker.pending_is_bound() {
            if let Some(wire) = worker.pending().map(<[u8]>::to_vec) {
                let (recovered, _) = self
                    .resolve_pending(worker, wire, Note::Keep, Start::Ask)
                    .await?;
                worker = recovered;
            }
        }
        let (worker, prepared) = self
            .edge
            .spawn_blocking(move || {
                let prepared = worker.prepare_bound(permit, ACP_ADDRESS, data)?;
                Ok::<_, ProviderError>((worker, prepared))
            })
            .await
            .map_err(unavailable)??;
        self.resolve_bound_registration(worker, permit.attempt, prepared)
            .await?
            .ok_or_else(|| unavailable("the receipt is not known on the current term"))
    }

    pub(super) async fn bound_registration_outcome(
        &self,
        id: AppAttemptId,
    ) -> crate::Result<ViewRegistrationLookup> {
        let (worker, prepared) = self.lookup_bound_registration(id).await?;
        let Some(prepared) = prepared else {
            return Ok(ViewRegistrationLookup::Unbound);
        };
        Ok(
            match self
                .resolve_bound_registration(worker, id, prepared)
                .await?
            {
                Some((handoff, _)) => ViewRegistrationLookup::Settled(handoff),
                None => ViewRegistrationLookup::Pending,
            },
        )
    }

    async fn lookup_bound_registration(
        &self,
        id: AppAttemptId,
    ) -> crate::Result<(OwnedMutexGuard<NativeWorker>, Option<BoundPreparation>)> {
        let worker = self.locked_worker().await?;
        self.edge
            .spawn_blocking(move || {
                let prepared = worker.bound_preparation(id)?;
                Ok((worker, prepared))
            })
            .await
            .map_err(unavailable)?
    }

    async fn resolve_bound_registration(
        &self,
        worker: OwnedMutexGuard<NativeWorker>,
        id: AppAttemptId,
        prepared: BoundPreparation,
    ) -> crate::Result<Option<(ViewRegistrationHandoff, crate::Result<()>)>> {
        let confirmed = if worker.pending_is_bound() && worker.next_sequence() == prepared.sequence
        {
            let wire = worker
                .pending()
                .ok_or_else(|| unavailable("missing bound wire"))?
                .to_vec();
            let (_, confirmed) = self
                .resolve_pending(worker, wire, Note::Bound(prepared), Start::Ask)
                .await?;
            confirmed
        } else {
            let Some(response) = self
                .client
                .receipt_with_live_finality(prepared.submission, &self.trust)
                .await
                .map_err(unavailable)?
            else {
                return Ok(None);
            };
            if !self.follower.chain.admitted(&response)? {
                return Ok(None);
            }
            let revision = response.revision.height;
            let receipt = response
                .verify_with_finality(prepared.submission, &self.trust)
                .map_err(unavailable)?
                .clone();
            super::submission::ConfirmedSubmission {
                receipt,
                revision,
                block_hash: response.revision.block_hash.parse().map_err(unavailable)?,
                sequence: prepared.sequence,
            }
        };
        let handoff = ViewRegistrationHandoff {
            id,
            receipt: VeraRegistrationReceipt {
                deployment: prepared.deployment,
                submission: prepared.submission.0,
                revision: confirmed.revision,
                execution_block: Some(confirmed.block_hash.0),
                sequence: confirmed.sequence,
            },
            created: confirmed.receipt.success(),
        };
        let result = if handoff.created {
            Ok(())
        } else {
            Err(rejected(&confirmed))
        };
        Ok(Some((handoff, result)))
    }

    pub(super) async fn acknowledge_bound_registration(
        &self,
        handoff: ViewRegistrationHandoff,
    ) -> crate::Result<()> {
        let (mut worker, bound) = self.lookup_bound_registration(handoff.id).await?;
        if worker.deployment_id() != handoff.receipt.deployment {
            return Err(unavailable("the handoff names another deployment"));
        }
        let Some(bound) = bound else {
            return Ok(());
        };
        if bound.submission.0 != handoff.receipt.submission
            || bound.sequence != handoff.receipt.sequence
        {
            return Err(unavailable("the handoff names another submission"));
        }
        let response = self
            .client
            .receipt_with_live_finality(bound.submission, &self.trust)
            .await
            .map_err(unavailable)?
            .ok_or_else(|| unavailable("the handoff receipt is unavailable"))?;
        let receipt = response
            .verify_with_finality(bound.submission, &self.trust)
            .map_err(unavailable)?;
        // A term replay may replace the execution block even at the same height.
        let execution_block = response
            .revision
            .block_hash
            .parse::<B256>()
            .map_err(unavailable)?;
        if !self.follower.chain.admitted(&response)?
            || response.revision.height != handoff.receipt.revision
            || Some(execution_block.0) != handoff.receipt.execution_block
            || receipt.success() != handoff.created
        {
            return Err(unavailable(
                "the handoff receipt changed on the admitted term",
            ));
        }
        self.edge
            .spawn_blocking(move || {
                worker.acknowledge_app_handoff(handoff.id, B256::from(handoff.receipt.submission))
            })
            .await
            .map_err(unavailable)?
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vera_rs::client::tests::Recorded;
    use crate::vera_rs::provider::{signer_tests::provider, transport_tests::Workers};
    use vera_delegation::testing::{Recording, Returns};

    #[nuclei::test]
    async fn startup_legacy_and_twin_cannot_send_a_bound_request() {
        let rpc = Recorded::answering(Ok(serde_json::Value::Null));
        let mut workers = Workers::new();
        let provider = provider(
            Recording::returning(Returns::Genuine),
            rpc.clone(),
            &mut workers,
        )
        .await;
        let owner = AppAttemptId::from_bytes([1; 16]);
        let twin = AppAttemptId::from_bytes([2; 16]);
        let objects = [AcpObject::new(
            "0707070707070707070707070707070707070707070707070707070707070707",
            "users",
            "bae-1",
        )];
        let data = calldata("test-bearer", &objects).unwrap();
        let mut worker = provider.locked_worker().await.unwrap();
        let prepared_data = data.clone();
        let permit = ViewRegistrationPermit {
            attempt: owner,
            journal: worker.journal_id(),
        };
        provider
            .edge
            .spawn_blocking(move || {
                worker
                    .prepare_bound(permit, ACP_ADDRESS, prepared_data)
                    .unwrap();
            })
            .await
            .unwrap();
        provider.recover_pending().await.unwrap();
        assert!(matches!(
            provider.confirm_tx(data.clone()).await,
            Err(ProviderError::Unavailable(_))
        ));
        assert!(matches!(
            provider.journal_owed(&data).await,
            Err(ProviderError::Unavailable(_))
        ));
        let digest = crate::provider::owed_request_digest(&data);
        assert!(matches!(
            provider.owed_outcome(&digest, None, Some(0)).await,
            Err(ProviderError::Unavailable(_))
        ));
        let (result, receipt) = provider
            .send_bound_registration(
                "test-bearer",
                &objects,
                ViewRegistrationPermit {
                    attempt: owner,
                    journal: acp::ViewJournalId::from_bytes([99; 16]),
                },
            )
            .await;
        assert!(matches!(result, Err(ProviderError::Unavailable(_))));
        assert!(receipt.is_none());
        let (result, receipt) = provider
            .send_bound_registration(
                "test-bearer",
                &objects,
                ViewRegistrationPermit {
                    attempt: twin,
                    journal: provider.view_journal_id,
                },
            )
            .await;
        assert!(matches!(result, Err(ProviderError::Unavailable(_))));
        assert!(receipt.is_none());
        assert!(rpc.calls.pop().is_none(), "a non-owner touched the RPC");
        let (worker, preparation) = provider.lookup_bound_registration(owner).await.unwrap();
        assert!(worker.pending_is_bound());
        assert!(preparation.is_some());
    }
}
