use std::path::Path;

use alloy_primitives::{Address, Bytes};
use vera_client::administration::CommandKeyRecord;
use vera_crypto::mldsa65::SigningKey;
use vera_domain::{ConsensusPublicKey, ExecutionReceipt, NativeRequest, ReceiptResponse};

use super::follow::{Confirmation, Journal};
use super::outcome_note::{Noted, OutcomeNote};
use crate::provider::ProviderError;

/// Where, in a worker's directory, the submissions it saw confirmed are kept.
const CONFIRMED: &str = "confirmed";

/// Native submission journal backed by DefraDB's configured keyring, with
/// the note of requests resolved by anyone but the caller that journaled
/// them (see `outcome_note.rs`) and the submissions it saw confirmed
/// (`follow::journal`).
pub struct NativeWorker {
    journal: vera_client::NativeWorker,
    note: OutcomeNote,
    confirmed: Journal,
    hybrid: Option<HybridSigning>,
}

struct HybridSigning {
    genesis_id: [u8; 32],
    binding: CommandKeyRecord,
    key: SigningKey,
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
        let confirmed =
            Journal::open(&directory.join(CONFIRMED), journal.next_sequence()).map_err(failure)?;
        Ok(Self {
            journal,
            note,
            confirmed,
            hybrid: None,
        })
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
    pub fn pending(&self) -> Option<&[u8]> {
        self.journal.pending()
    }

    pub fn prepare(&mut self, target: Address, calldata: Bytes) -> crate::Result<&[u8]> {
        match &self.hybrid {
            Some(hybrid) => self.journal.prepare_hybrid(
                target,
                calldata,
                hybrid.genesis_id,
                &hybrid.binding,
                &hybrid.key,
                &mut rand::rngs::SysRng,
            ),
            None => self.journal.prepare(target, calldata),
        }
        .map_err(failure)
    }

    /// Compressed public key used to enroll this worker for hybrid commands.
    pub fn public_key(&self) -> &[u8; 48] {
        self.journal.public_key()
    }

    /// Install the key selected by the host and its verified Vera binding.
    pub fn configure_hybrid_signing(
        &mut self,
        genesis_id: [u8; 32],
        binding: CommandKeyRecord,
        key: SigningKey,
    ) -> crate::Result<()> {
        if genesis_id == [0; 32]
            || binding.generation == 0
            || binding.public_key != key.public_key()
        {
            return Err(failure(
                "the worker signing key does not match its certified binding",
            ));
        }
        self.hybrid = Some(HybridSigning {
            genesis_id,
            binding,
            key,
        });
        Ok(())
    }

    pub(super) fn needs_hybrid_recovery(&self) -> bool {
        self.hybrid.is_some()
    }

    pub(super) fn recover_wire(&mut self, wire: &[u8]) -> crate::Result<Vec<u8>> {
        if self.pending() != Some(wire) {
            return Err(failure(
                "recovery request differs from the pending journal entry",
            ));
        }
        let request = NativeRequest::decode_wire(wire)
            .map_err(failure)?
            .into_native();
        Ok(self.prepare(request.target, request.calldata)?.to_vec())
    }

    /// Advances past the pending request once `response` verifies as its
    /// receipt. The request is kept as confirmed first, so a crash in
    /// between leaves it pending, and confirming it again keeps it once.
    pub fn acknowledge(
        &mut self,
        response: &ReceiptResponse,
        trusted: &ConsensusPublicKey,
    ) -> crate::Result<ExecutionReceipt> {
        let wire = self
            .pending()
            .ok_or_else(|| failure("no pending request"))?
            .to_vec();
        let submission = NativeRequest::decode_wire(&wire)
            .map(NativeRequest::into_native)
            .map_err(failure)?
            .tx_id()
            .0;
        response.verify(submission, trusted).map_err(failure)?;
        self.confirmed
            .record(&Confirmation {
                sequence: self.next_sequence(),
                submission,
                height: response.revision.height,
                wire,
            })
            .map_err(failure)?;
        self.journal.acknowledge(response, trusted).map_err(failure)
    }

    /// Note, durably, what the pending request came to, before
    /// [`acknowledge`](Self::acknowledge) lets it go. Blocking IO.
    pub fn note(&mut self, outcome: Noted) -> crate::Result<()> {
        self.note.record(outcome)
    }

    /// The outcome noted for the request the caller names: by `tx` when it
    /// recorded one, else by `digest` among those numbered from `floor` on.
    pub fn noted(&self, digest: &str, tx: Option<&str>, floor: Option<u64>) -> Option<&Noted> {
        self.note.get(digest, tx, floor)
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

#[cfg(test)]
mod tests;
