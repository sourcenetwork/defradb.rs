use std::{path::Path, sync::Arc};

use alloy_primitives::{Address, Bytes};
use alloy_sol_types::SolCall as _;
use rand::TryRng;
use vera_client::administration::{CommandKeyChange, CommandKeyRecord};
use vera_client::VERA_ADDRESS;
use vera_crypto::mldsa65::SigningKey;
use vera_domain::{ExecutionReceipt, FinalityTrust, NativeRequest, ReceiptResponse};
use vera_modules::vera::abi::IVera;
use zeroize::Zeroizing;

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
    staged_key: Option<SigningKey>,
    /// The rotation key seeds of generations 2 and later the keyring held at
    /// open, in generation order, so a reopened worker activates a certified
    /// rotation without a retained keyring.
    rotation_seeds: Vec<Zeroizing<Vec<u8>>>,
    keyring: Option<Arc<dyn keyring::Keyring>>,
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
        let staged_key = load_signing_key(keyring, &signing_key_name(&journal, 1))?;
        let mut rotation_seeds = Vec::new();
        while let Some(seed) = load_seed(
            keyring,
            &signing_key_name(&journal, rotation_seeds.len() as u64 + 2),
        )? {
            rotation_seeds.push(seed);
        }
        Ok(Self {
            journal,
            note,
            confirmed,
            hybrid: None,
            staged_key,
            rotation_seeds,
            keyring: None,
        })
    }

    /// Open a worker and retain its keyring for operator enrollment requests.
    pub fn open_with_keyring(
        directory: &Path,
        keyring: Arc<dyn keyring::Keyring>,
        deployment: u64,
    ) -> crate::Result<Self> {
        let mut worker = Self::open(directory, keyring.as_ref(), deployment)?;
        worker.keyring = Some(keyring);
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

    /// Stage a device-local co-signing key and return an enrollment request for
    /// the deployment's operators. Repeated calls use the same stored key.
    pub(super) fn stage_hybrid_signing(
        &mut self,
        genesis_id: [u8; 32],
        expected_generation: u64,
    ) -> crate::Result<CommandKeyChange> {
        if genesis_id == [0; 32] {
            return Err(failure(
                "hybrid command enrollment requires a genesis identifier",
            ));
        }

        let active_generation = self
            .hybrid
            .as_ref()
            .map_or(0, |hybrid| hybrid.binding.generation);
        if active_generation != expected_generation {
            return Err(failure(
                "hybrid worker generation differs from the requested generation",
            ));
        }
        let generation = expected_generation
            .checked_add(1)
            .ok_or_else(|| failure("hybrid command key generation exhausted"))?;
        let keyring = self.keyring.as_deref().ok_or_else(|| {
            ProviderError::Unsupported(
                "this Vera worker has no configured enrollment keyring".into(),
            )
        })?;
        let name = signing_key_name(&self.journal, generation);
        let mut rng = rand::rngs::SysRng;
        let key = match load_signing_key(keyring, &name)? {
            Some(key) => key,
            None => {
                let mut seed = Zeroizing::new([0; 32]);
                rng.try_fill_bytes(seed.as_mut()).map_err(failure)?;
                match keyring.create(&name, seed.as_ref()) {
                    Ok(()) | Err(keyring::Error::AlreadyExists(_)) => {}
                    Err(error) => return Err(failure(error)),
                }
                load_signing_key(keyring, &name)?
                    .ok_or_else(|| failure("stored hybrid command key disappeared"))?
            }
        };
        let change = CommandKeyChange::sign(
            &genesis_id,
            *self.public_key(),
            expected_generation,
            &key,
            &mut rng,
        )
        .map_err(failure)?;
        if generation == 1 {
            self.staged_key = Some(key);
        }
        Ok(change)
    }

    pub(super) fn verify_first_hybrid_binding(
        &self,
        genesis_id: [u8; 32],
        binding: &CommandKeyRecord,
    ) -> crate::Result<()> {
        let local_key = match &self.hybrid {
            Some(hybrid) if hybrid.genesis_id == genesis_id && hybrid.binding.generation == 1 => {
                Some(&hybrid.key)
            }
            Some(_) => None,
            None => self.staged_key.as_ref(),
        };
        if binding.generation != 1
            || !local_key.is_some_and(|key| key.public_key() == binding.public_key)
        {
            return Err(ProviderError::Config(
                "the certified hybrid enrollment differs from this worker's first-generation key"
                    .into(),
            ));
        }
        Ok(())
    }

    pub(super) fn has_staged_key(&self) -> bool {
        self.staged_key.is_some()
    }

    pub(super) fn activate_staged_key(
        &mut self,
        genesis_id: [u8; 32],
        binding: CommandKeyRecord,
    ) -> crate::Result<()> {
        let key = if binding.generation == 1 {
            self.staged_key
                .take()
                .ok_or_else(|| failure("no device-local hybrid command key"))?
        } else {
            self.stored_rotation_key(binding.generation)?
        };
        self.configure_hybrid_signing(genesis_id, binding, key)
    }

    fn stored_rotation_key(&self, generation: u64) -> crate::Result<SigningKey> {
        let loaded = generation
            .checked_sub(2)
            .and_then(|index| usize::try_from(index).ok())
            .and_then(|index| self.rotation_seeds.get(index));
        if let Some(seed) = loaded {
            return signing_key(seed);
        }
        let keyring = self
            .keyring
            .as_deref()
            .ok_or_else(|| failure("hybrid worker has no retained keyring"))?;
        load_signing_key(keyring, &signing_key_name(&self.journal, generation))?.ok_or_else(|| {
            failure("no device-local key for the certified hybrid command generation")
        })
    }

    pub(super) fn verify_staged_rotation(&self, change: &CommandKeyChange) -> crate::Result<u64> {
        let next = change
            .expected_generation
            .checked_add(1)
            .filter(|next| *next > 1)
            .ok_or_else(|| failure("invalid command key rotation generation"))?;
        if &change.signer != self.public_key()
            || self.stored_rotation_key(next)?.public_key() != change.public_key
        {
            return Err(failure("rotation does not match this worker's staged key"));
        }
        Ok(next)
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
        // The rotation is authorized by the key it replaces. Its receipt may
        // survive while a later term voids the key change and replays this wire.
        if request.target == VERA_ADDRESS
            && request
                .calldata
                .starts_with(&IVera::rotateHybridCommandKeyCall::SELECTOR)
        {
            return Ok(wire.to_vec());
        }
        Ok(self.prepare(request.target, request.calldata)?.to_vec())
    }

    /// Advances past the pending request once `response` verifies as its
    /// receipt. The request is kept as confirmed first, so a crash in
    /// between leaves it pending, and confirming it again keeps it once.
    pub fn acknowledge(
        &mut self,
        response: &ReceiptResponse,
        trusted: &impl FinalityTrust,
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
        response
            .verify_with_finality(submission, trusted)
            .map_err(failure)?;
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

fn signing_key_name(journal: &vera_client::NativeWorker, generation: u64) -> String {
    let base = format!(
        "vera-mldsa65-{}-{}",
        journal.deployment_id(),
        hex::encode(journal.public_key())
    );
    if generation == 1 {
        base
    } else {
        format!("{base}-{generation}")
    }
}

fn load_signing_key(
    keyring: &dyn keyring::Keyring,
    name: &str,
) -> crate::Result<Option<SigningKey>> {
    load_seed(keyring, name)?
        .map(|seed| signing_key(&seed))
        .transpose()
}

fn load_seed(
    keyring: &dyn keyring::Keyring,
    name: &str,
) -> crate::Result<Option<Zeroizing<Vec<u8>>>> {
    match keyring.get(name) {
        Ok(seed) => Ok(Some(seed)),
        Err(keyring::Error::NotFound(_)) => Ok(None),
        Err(error) => Err(failure(error)),
    }
}

fn signing_key(seed: &[u8]) -> crate::Result<SigningKey> {
    let seed = seed
        .try_into()
        .map_err(|_| failure("invalid device-local hybrid command seed length"))?;
    Ok(SigningKey::from_seed(seed))
}

#[cfg(test)]
mod tests;
