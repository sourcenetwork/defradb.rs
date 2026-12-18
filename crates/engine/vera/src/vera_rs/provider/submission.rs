use crate::vera_rs::client::ClientError;
use alloy_primitives::{Address, Bytes, B256};
use regolith::sync::OwnedMutexGuard;
use vera_domain::{ExecutionReceipt, NativeRequest};
use vera_modules::acp::types::PolicyCmd;

use super::{policy_cmd, NativeWorker, ProviderError, VeraRsProvider, ACP_ADDRESS};
use crate::provider::owed_request_digest;
use crate::vera_rs::outcome_note::Noted;
use crate::vera_rs::receipt_wait::{until_receipt, Start};
use crate::vera_rs::worker::BoundPreparation;

/// Whether resolving a journaled request notes its outcome.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Note {
    /// Its caller did not journal it: note it.
    Keep,
    /// Its caller journaled it and learns the outcome itself.
    Skip,
    /// A view binding is settled only on the currently admitted term.
    Bound(BoundPreparation),
}

pub(super) struct ConfirmedSubmission {
    pub receipt: ExecutionReceipt,
    pub revision: u64,
    pub block_hash: B256,
    pub sequence: u64,
}

fn unavailable(cause: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(format!("native submission: {cause}"))
}

fn successful(result: ConfirmedSubmission) -> crate::Result<ConfirmedSubmission> {
    if result.receipt.success() {
        Ok(result)
    } else {
        Err(rejected(&result))
    }
}

/// The error a refused submission is reported with, with the refusal the
/// receipt commits to when it carries one.
pub(super) fn rejected(result: &ConfirmedSubmission) -> ProviderError {
    let rejected = format!(
        "submission {:#x} was rejected at revision {}",
        result.receipt.tx_hash, result.revision,
    );
    ProviderError::Transaction(match &result.receipt.refusal {
        Some(refusal) => format!("{rejected}: {refusal}"),
        None => rejected,
    })
}

impl VeraRsProvider {
    pub(super) async fn recover_pending(&self) -> crate::Result<()> {
        if self.follower.admit().is_err() {
            tracing::warn!(
                "a Vera term is not settled; the pending native submission waits for recovery"
            );
            return Ok(());
        }
        let worker = self.worker.clone().lock_owned().await;
        worker.ready()?;
        if worker.pending_is_bound() {
            return Ok(());
        }
        if let Some(wire) = worker.pending().map(<[u8]>::to_vec) {
            let (_, confirmed) = self
                .resolve_pending(worker, wire, Note::Keep, Start::Ask)
                .await?;
            tracing::info!(submission = %confirmed.receipt.tx_hash, success = confirmed.receipt.success(), "Recovered native submission");
        }
        Ok(())
    }

    /// Submit `command` under `bearer_token`.
    pub(super) async fn send_command(
        &self,
        bearer_token: &str,
        command: &crate::PolicyCommand<'_>,
    ) -> crate::Result<()> {
        let typed = policy_cmd::typed(command)?;
        self.send_policy_cmd(bearer_token, command.policy_id, &typed)
            .await
    }

    /// Submit `command` on `policy_id` under `bearer_token`.
    pub(super) async fn send_policy_cmd(
        &self,
        bearer_token: &str,
        policy_id: &str,
        command: &PolicyCmd,
    ) -> crate::Result<()> {
        let calldata = policy_cmd::calldata(bearer_token, policy_id, command)?;
        self.send_tx(calldata).await.map(drop)
    }

    pub(super) async fn send_tx(&self, data: Bytes) -> crate::Result<ExecutionReceipt> {
        Ok(self.send_tx_with_sequence(data).await?.receipt)
    }

    pub(super) async fn send_tx_with_sequence(
        &self,
        data: Bytes,
    ) -> crate::Result<ConfirmedSubmission> {
        successful(self.confirm_tx(data).await?)
    }

    /// Submits `data` and returns its verified receipt, a refusal included,
    /// for a caller that answers a refusal itself.
    pub(super) async fn confirm_tx(&self, data: Bytes) -> crate::Result<ConfirmedSubmission> {
        self.confirm_module_tx(ACP_ADDRESS, data).await
    }

    /// A creation receipt must come from a new execution, not an identical
    /// request that was pending before this caller acquired the worker.
    pub(super) async fn confirm_fresh_tx(&self, data: Bytes) -> crate::Result<ConfirmedSubmission> {
        successful(self.confirm_submission(ACP_ADDRESS, data, false).await?)
    }

    pub(super) async fn confirm_module_tx(
        &self,
        target: Address,
        data: Bytes,
    ) -> crate::Result<ConfirmedSubmission> {
        self.confirm_submission(target, data, true).await
    }

    async fn confirm_submission(
        &self,
        target: Address,
        data: Bytes,
        adopt_identical: bool,
    ) -> crate::Result<ConfirmedSubmission> {
        self.admitted().await?;
        let mut worker = nuclei::time::timeout(self.sync_timeout, self.worker.clone().lock_owned())
            .await
            .map_err(|_| unavailable("worker is busy"))?;
        // A term check holds the worker while it runs: one that ran while
        // this call waited for it may have left the provider closed or with
        // changes still to owe again.
        self.follower.admit()?;
        worker.ready()?;
        if worker.pending_is_bound() {
            return Err(unavailable("the pending request belongs to a view attempt"));
        }
        if let Some(wire) = worker.pending().map(<[u8]>::to_vec) {
            let tx = NativeRequest::decode_wire(&wire)
                .map(NativeRequest::into_native)
                .map_err(unavailable)?;
            let retry = tx.target == target && tx.calldata == data;
            // Noted even when its bytes are ours: the drainer may have
            // journaled them and know the request by its digest alone.
            let (recovered, confirmed) = self
                .resolve_pending(worker, wire, Note::Keep, Start::Ask)
                .await?;
            worker = recovered;
            if adopt_identical && retry {
                return Ok(confirmed);
            }
        }
        let (worker, wire) = self.journal_native(worker, target, data).await?;
        let (_, confirmed) = self
            .resolve_pending(worker, wire, Note::Skip, Start::Send)
            .await?;
        Ok(confirmed)
    }

    /// Persist the exact signed request in the worker's existing journal.
    pub(super) async fn journal_native(
        &self,
        mut worker: OwnedMutexGuard<NativeWorker>,
        target: Address,
        data: Bytes,
    ) -> crate::Result<(OwnedMutexGuard<NativeWorker>, Vec<u8>)> {
        self.edge
            .spawn_blocking(move || {
                let wire = worker.prepare(target, data)?.to_vec();
                Ok((worker, wire))
            })
            .await
            .map_err(unavailable)?
    }

    /// Drives the journaled request `wire` to its acknowledged receipt,
    /// asking at each newly verified height (`receipt_wait.rs`); `start`
    /// says whether it may have been sent before.
    /// With [`Note::Keep`] its outcome is noted under its digest before the
    /// journal lets it go: the caller did not journal it, and the one that
    /// did may know it by its digest alone (`outcome_note.rs`).
    /// Modeled by proofs/tla/PendingSubmission.tla, its wait by
    /// ReceiptWait.tla, and the note by AcpOutbox.tla's JRecover.
    pub(super) async fn resolve_pending(
        &self,
        worker: OwnedMutexGuard<NativeWorker>,
        wire: Vec<u8>,
        note: Note,
        start: Start,
    ) -> crate::Result<(OwnedMutexGuard<NativeWorker>, ConfirmedSubmission)> {
        worker.ready()?;
        if !matches!(note, Note::Bound(_)) && worker.pending_is_bound() {
            return Err(unavailable("the pending request belongs to another caller"));
        }
        let (worker, wire) = if start == Start::Ask && worker.needs_hybrid_recovery() {
            self.edge
                .spawn_blocking(move || {
                    let mut worker = worker;
                    let wire = worker.recover_wire(&wire)?;
                    Ok::<_, ProviderError>((worker, wire))
                })
                .await
                .map_err(unavailable)??
        } else {
            (worker, wire)
        };
        worker.ready()?;
        let tx = NativeRequest::decode_wire(&wire)
            .map(NativeRequest::into_native)
            .map_err(unavailable)?;
        let hash = tx.tx_id().0;
        let bound = match note {
            Note::Bound(prepared) => {
                worker.validate_bound_send(&prepared)?;
                if prepared.submission != hash {
                    return Err(unavailable(
                        "the pending wire does not match the prepared attempt",
                    ));
                }
                true
            }
            _ => false,
        };
        let check_term = bound || tx.target != ACP_ADDRESS;
        let chain = &self.follower.chain;
        let (client, trusted, wire) = (&self.client, &self.trust, &wire);
        let response = nuclei::time::timeout(
            self.sync_timeout,
            until_receipt(
                self.light_client.as_ref(),
                &self.receipt_fallback,
                start,
                move || async move {
                    match client.receipt_with_live_finality(hash, trusted).await {
                        Ok(Some(response)) if check_term && !chain.admitted(&response)? => Ok(None),
                        Ok(found) => Ok(found),
                        Err(error) if error.client_error().is_some_and(ClientError::retryable) => {
                            Ok(None)
                        }
                        Err(error) => Err(unavailable(error)),
                    }
                },
                move || async move {
                    match client.send(wire).await {
                        Ok(_) => Ok(true),
                        Err(error) if error.client_error().is_some_and(ClientError::retryable) => {
                            Ok(false)
                        }
                        // Admission errors cannot disprove an earlier submission.
                        Err(error)
                            if matches!(error.client_error(), Some(ClientError::Rpc { .. })) =>
                        {
                            Ok(true)
                        }
                        Err(error) => Err(unavailable(error)),
                    }
                },
            ),
        )
        .await
        .map_err(|_| {
            unavailable(format!(
                "confirmation unavailable for {hash:#x}; request retained"
            ))
        })??;
        let revision = response.revision.height;
        let block_hash = response.revision.block_hash.parse().map_err(unavailable)?;
        edge::compat(
            self.light_client
                .wait_for_height(revision, self.sync_timeout),
        )
        .await
        .map_err(unavailable)?;
        if check_term && !chain.admitted(&response)? {
            let message = if bound {
                "the certified term voided this view receipt".to_owned()
            } else {
                format!("receipt for {hash:#x} was superseded by a new term; request retained")
            };
            return Err(unavailable(message));
        }
        let trusted = self.trust.clone();
        self.edge
            .spawn_blocking(move || {
                let mut worker = worker;
                if note == Note::Keep && tx.target == ACP_ADDRESS {
                    let receipt = response
                        .verify_with_finality(hash, &trusted)
                        .map_err(unavailable)?;
                    worker.note(Noted {
                        digest: owed_request_digest(&tx.calldata),
                        tx: format!("{hash:#x}"),
                        sequence: tx.nonce,
                        success: receipt.success(),
                    })?;
                }
                let receipt = worker.acknowledge(&response, &trusted)?;
                Ok((
                    worker,
                    ConfirmedSubmission {
                        receipt,
                        revision,
                        block_hash,
                        sequence: tx.nonce,
                    },
                ))
            })
            .await
            .map_err(unavailable)?
    }
}
