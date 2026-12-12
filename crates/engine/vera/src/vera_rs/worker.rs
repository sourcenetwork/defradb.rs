use std::path::Path;

use acp::{AppAttemptId, ViewJournalId, ViewRegistrationPermit};
use alloy_primitives::{Address, Bytes, B256};
use serde::{Deserialize, Serialize};
use vera_domain::{ConsensusPublicKey, ExecutionReceipt, NativeTx, ReceiptResponse};

use super::follow::{Confirmation, Journal};
use super::outcome_note::{Noted, OutcomeNote};
use crate::provider::ProviderError;

mod journal_identity;
mod preparation_binding;
use preparation_binding::{sync_directory, Bindings, Reservation};

/// Where, in a worker's directory, the submissions it saw confirmed are kept.
const CONFIRMED: &str = "confirmed";

/// Native submission journal backed by DefraDB's configured keyring, with
/// the note of requests resolved by anyone but the caller that journaled
/// them (see `outcome_note.rs`) and the submissions it saw confirmed
/// (`follow::journal`).
pub struct NativeWorker {
    journal: vera_client::NativeWorker,
    journal_id: ViewJournalId,
    note: OutcomeNote,
    confirmed: Journal,
    bindings: Bindings,
    uncertain: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct BoundConfirmation {
    pub(crate) submission: B256,
    pub(crate) revision: u64,
    pub(crate) success: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BoundPreparation {
    pub(crate) attempt: AppAttemptId,
    pub(crate) journal: ViewJournalId,
    pub(crate) deployment: u64,
    pub(crate) sequence: u64,
    pub(crate) submission: B256,
    pub(crate) confirmation: Option<BoundConfirmation>,
}

fn failure(cause: impl std::fmt::Display) -> ProviderError {
    ProviderError::Unavailable(cause.to_string())
}

impl NativeWorker {
    pub fn open(
        directory: &Path,
        keyring: &dyn keyring::Keyring,
        deployment: u64,
    ) -> crate::Result<Self> {
        let journal = vera_client::NativeWorker::open(
            directory,
            deployment,
            |name| keyring.get(name),
            |name, bytes| keyring.set(name, bytes),
        )
        .map_err(failure)?;
        let note = OutcomeNote::open(directory)?;
        let confirmed_directory = directory.join(CONFIRMED);
        let confirmed =
            Journal::open(&confirmed_directory, journal.next_sequence()).map_err(failure)?;
        sync_directory(&confirmed_directory)?;
        // Stabilize any SDK or wrapper replacement that returned an uncertain error.
        sync_directory(directory)?;
        let journal_id = journal_identity::open(directory, &journal)?;
        let bindings = Bindings::open(directory, &journal, journal_id)?;
        let mut worker = Self {
            journal,
            journal_id,
            note,
            confirmed,
            bindings,
            uncertain: false,
        };
        worker.finish_reserved_prepare()?;
        Ok(worker)
    }

    pub fn did(&self) -> &str {
        self.journal.did()
    }
    pub fn deployment_id(&self) -> u64 {
        self.journal.deployment_id()
    }
    pub fn next_sequence(&self) -> u64 {
        self.journal.next_sequence()
    }

    pub(crate) fn journal_id(&self) -> ViewJournalId {
        self.journal_id
    }

    pub(crate) fn require_journal(&self, expected: ViewJournalId) -> crate::Result<()> {
        self.ready()?;
        if expected != self.journal_id() {
            return Err(failure(
                "the released Vera attempt names a different worker journal",
            ));
        }
        Ok(())
    }

    pub fn pending(&self) -> Option<&[u8]> {
        if self.uncertain {
            None
        } else {
            self.journal.pending()
        }
    }

    /// A legacy caller cannot claim or schedule this wire by its command bytes.
    pub(crate) fn pending_is_bound(&self) -> bool {
        self.bindings.active(self.next_sequence()).is_some()
    }

    pub fn prepare(&mut self, target: Address, calldata: Bytes) -> crate::Result<&[u8]> {
        self.ready()?;
        if self.pending_is_bound() {
            return Err(failure(
                "the Vera sequence is reserved for an application attempt",
            ));
        }
        // The pinned SDK does not write when comparing against a pending wire.
        if self.journal.pending().is_some() {
            return self.journal.prepare(target, calldata).map_err(failure);
        }
        self.prepare_new(target, calldata)
    }

    pub(crate) fn prepare_bound(
        &mut self,
        permit: ViewRegistrationPermit,
        target: Address,
        calldata: Bytes,
    ) -> crate::Result<BoundPreparation> {
        self.require_journal(permit.journal)?;
        let id = permit.attempt;
        let active = self
            .bindings
            .active(self.next_sequence())
            .filter(|entry| entry.id == id);
        let matches = if let Some(entry) = active {
            entry.target == target && entry.calldata == calldata
        } else if let Some(handoff) = self.bindings.handoff(id)? {
            handoff.matches_request(target, &calldata)
        } else {
            self.reserve(id, target, calldata)?;
            true
        };
        if !matches {
            return Err(failure(
                "the application attempt already names a different Vera request",
            ));
        }
        self.finish_reserved_prepare()?;
        self.bound_preparation(id)?
            .ok_or_else(|| failure("missing application preparation"))
    }

    /// Looks up the private handoff by ID. Performs blocking file IO.
    pub(crate) fn bound_preparation(
        &self,
        id: AppAttemptId,
    ) -> crate::Result<Option<BoundPreparation>> {
        self.ready()?;
        let deployment = self.deployment_id();
        let sequence = self.next_sequence();
        let handoff = self.bindings.handoff(id)?;
        if let Some(entry) = self
            .bindings
            .active(sequence)
            .filter(|entry| entry.id == id)
        {
            let wire = self
                .journal
                .pending()
                .ok_or_else(|| failure("the reserved Vera wire has not been prepared"))?;
            let submission = entry.submission(wire, deployment)?;
            let confirmation = handoff.map(|entry| entry.confirmation);
            check_confirmation(submission, confirmation)?;
            return Ok(Some(BoundPreparation {
                attempt: id,
                journal: self.journal_id(),
                deployment,
                sequence,
                submission,
                confirmation,
            }));
        }
        let Some(handoff) = handoff else {
            return Ok(None);
        };
        if handoff.sequence >= sequence {
            return Err(failure(
                "Vera handoff conflicts with the current SDK sequence",
            ));
        }
        Ok(Some(BoundPreparation {
            attempt: id,
            journal: self.journal_id(),
            deployment,
            sequence: handoff.sequence,
            submission: handoff.confirmation.submission,
            confirmation: Some(handoff.confirmation),
        }))
    }

    /// Check the exact bound wire again before the provider can send it.
    pub(crate) fn validate_bound_send(&self, prepared: &BoundPreparation) -> crate::Result<()> {
        self.require_journal(prepared.journal)?;
        let active = self
            .bindings
            .active(self.next_sequence())
            .filter(|entry| entry.id == prepared.attempt && entry.sequence == prepared.sequence)
            .ok_or_else(|| failure("released Vera attempt no longer owns the pending slot"))?;
        let wire = self
            .pending()
            .ok_or_else(|| failure("missing released Vera pending wire"))?;
        if active.submission(wire, self.deployment_id())? != prepared.submission
            || prepared.deployment != self.deployment_id()
        {
            return Err(failure(
                "pending Vera wire differs from the released request",
            ));
        }
        Ok(())
    }

    pub(crate) fn acknowledge_app_handoff(
        &mut self,
        id: AppAttemptId,
        submission: B256,
    ) -> crate::Result<()> {
        let Some(prepared) = self.bound_preparation(id)? else {
            return Ok(());
        };
        if prepared.submission != submission
            || prepared.confirmation.is_none()
            || prepared.sequence >= self.next_sequence()
        {
            return Err(failure(
                "the application handoff cannot release this Vera reservation",
            ));
        }
        let result = self.bindings.forget(id);
        self.check_write(result)
    }

    fn reserve(&mut self, id: AppAttemptId, target: Address, calldata: Bytes) -> crate::Result<()> {
        let sequence = self.next_sequence();
        if self.journal.pending().is_some() || self.bindings.active(sequence).is_some() {
            return Err(failure(
                "the Vera worker already has a reserved or pending request",
            ));
        }
        self.check_wire_size(target, &calldata)?;
        let result = self.bindings.reserve(Reservation {
            id,
            sequence,
            target,
            calldata,
        });
        self.check_write(result)
    }

    fn finish_reserved_prepare(&mut self) -> crate::Result<()> {
        let Some(active) = self.bindings.active(self.next_sequence()) else {
            return Ok(());
        };
        let confirmation = self
            .bindings
            .handoff(active.id)?
            .map(|entry| entry.confirmation);
        if let Some(wire) = self.journal.pending() {
            let submission = active.submission(wire, self.deployment_id())?;
            check_confirmation(submission, confirmation)?;
        } else {
            if confirmation.is_some() {
                return Err(failure(
                    "the confirmed Vera reservation has no pending wire",
                ));
            }
            self.prepare_new(active.target, active.calldata.clone())?;
        }
        Ok(())
    }

    fn check_wire_size(&self, target: Address, calldata: &Bytes) -> crate::Result<()> {
        if self.next_sequence() == u64::MAX {
            return Err(failure("native Vera sequence exhausted"));
        }
        // The SDK wire overhead is below 256 bytes. Near the limit, measure it
        // exactly with placeholders the same width as SDK keys and signatures.
        if calldata.len() > vera_domain::MAX_TX_BYTES
            || (vera_domain::MAX_TX_BYTES - calldata.len() < 256
                && (NativeTx {
                    chain_id: self.deployment_id(),
                    nonce: self.next_sequence(),
                    bls_pubkey: Default::default(),
                    target,
                    calldata: calldata.clone(),
                    signature: Default::default(),
                })
                .encode_wire()
                .len()
                    > vera_domain::MAX_TX_BYTES)
        {
            return Err(failure("signed Vera request exceeds the SDK byte limit"));
        }
        Ok(())
    }

    fn prepare_new(&mut self, target: Address, calldata: Bytes) -> crate::Result<&[u8]> {
        self.check_wire_size(target, &calldata)?;
        match self.journal.prepare(target, calldata) {
            Ok(wire) => Ok(wire),
            Err(error) => {
                self.uncertain = true;
                Err(failure(error))
            }
        }
    }

    pub(crate) fn ready(&self) -> crate::Result<()> {
        if self.uncertain {
            return Err(failure(
                "Vera worker journal write is uncertain; reopen the worker",
            ));
        }
        Ok(())
    }

    fn check_write<T>(&mut self, result: crate::Result<T>) -> crate::Result<T> {
        if result.is_err() {
            self.uncertain = true;
        }
        result
    }

    /// Advances past the pending request once `response` verifies as its
    /// receipt. The request is kept as confirmed first, so a crash in
    /// between leaves it pending, and confirming it again keeps it once.
    pub fn acknowledge(
        &mut self,
        response: &ReceiptResponse,
        trusted: &ConsensusPublicKey,
    ) -> crate::Result<ExecutionReceipt> {
        self.ready()?;
        let wire = self
            .pending()
            .ok_or_else(|| failure("no pending request"))?
            .to_vec();
        let submission = NativeTx::decode_wire(&wire).map_err(failure)?.tx_id().0;
        let receipt = response.verify(submission, trusted).map_err(failure)?;
        if let Some(entry) = self.bindings.active(self.next_sequence()) {
            entry.submission(&wire, self.deployment_id())?;
            let result = self.bindings.confirm(
                entry.id,
                BoundConfirmation {
                    submission,
                    revision: response.revision.height,
                    success: receipt.success(),
                },
            );
            self.check_write(result)?;
        }
        let result = self
            .confirmed
            .record(&Confirmation {
                sequence: self.next_sequence(),
                submission,
                height: response.revision.height,
                success: Some(receipt.success()),
                wire,
            })
            .map_err(failure);
        self.check_write(result)?;
        let result = self.journal.acknowledge(response, trusted).map_err(failure);
        let receipt = self.check_write(result)?;
        let result = self.bindings.retire_advanced(self.next_sequence());
        self.check_write(result)?;
        Ok(receipt)
    }

    /// Note, durably, what the pending request came to, before
    /// [`acknowledge`](Self::acknowledge) lets it go. Blocking IO.
    pub fn note(&mut self, outcome: Noted) -> crate::Result<()> {
        self.ready()?;
        let result = self.note.record(outcome);
        self.check_write(result)
    }

    /// The outcome noted for the request the caller names: by `tx` when it
    /// recorded one, else by `digest` among those numbered from `floor` on.
    pub fn noted(&self, digest: &str, tx: Option<&str>, floor: Option<u64>) -> Option<&Noted> {
        if self.uncertain {
            None
        } else {
            self.note.get(digest, tx, floor)
        }
    }

    /// The submissions this worker saw confirmed.
    pub(super) fn confirmed(&mut self) -> &mut Journal {
        &mut self.confirmed
    }

    /// The submissions this worker saw confirmed, and the note of outcomes,
    /// for a term check that revises what it sent again.
    pub(super) fn confirmed_and_note(&mut self) -> (&mut Journal, &mut OutcomeNote) {
        (&mut self.confirmed, &mut self.note)
    }
}

fn check_confirmation(
    submission: B256,
    confirmation: Option<BoundConfirmation>,
) -> crate::Result<()> {
    if confirmation.is_some_and(|entry| entry.submission != submission) {
        return Err(failure(
            "pending Vera wire conflicts with the application confirmation",
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
