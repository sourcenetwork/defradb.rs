use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};

use acp::{AppAttemptId, ViewJournalId};
use alloy_primitives::{Address, Bytes, Keccak256, B256};
use serde::{Deserialize, Serialize};
use vera_domain::NativeRequest;

use super::{failure, BoundConfirmation};
use crate::vera_rs::outcome_note::{persist_before_rename, remove_staging};

const VERSION: u8 = 1;
// Bytes serializes as a hex string; a record contains at most one SDK request.
const MAX_RECORD_BYTES: usize = 2 * vera_domain::MAX_TX_BYTES + 4096;
const MAX_HANDOFF_BYTES: usize = 4096;

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Reservation {
    pub(super) id: AppAttemptId,
    pub(super) sequence: u64,
    pub(super) target: Address,
    pub(super) calldata: Bytes,
}

impl Reservation {
    pub(super) fn submission(&self, wire: &[u8], deployment: u64) -> crate::Result<B256> {
        let tx = NativeRequest::decode_wire(wire)
            .map(NativeRequest::into_native)
            .map_err(failure)?;
        if tx.chain_id != deployment
            || tx.nonce != self.sequence
            || tx.target != self.target
            || tx.calldata != self.calldata
        {
            return Err(failure(
                "pending Vera wire conflicts with the application reservation",
            ));
        }
        Ok(tx.tx_id().0)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Handoff {
    id: AppAttemptId,
    pub(super) sequence: u64,
    target: Address,
    request_digest: B256,
    pub(super) confirmation: BoundConfirmation,
}

impl Handoff {
    pub(super) fn matches_request(&self, target: Address, calldata: &[u8]) -> bool {
        self.target == target && self.request_digest == request_digest(target, calldata)
    }
}

fn request_digest(target: Address, calldata: &[u8]) -> B256 {
    // The fixed-width address makes the boundary before the calldata unambiguous.
    let mut digest = Keccak256::new();
    digest.update(b"DefraDB Vera application request v1\0");
    digest.update(target.as_slice());
    digest.update(calldata);
    digest.finalize()
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Stored<T> {
    version: u8,
    worker: String,
    deployment: u64,
    journal: ViewJournalId,
    record: T,
}

pub(super) struct Bindings {
    directory: PathBuf,
    worker: String,
    deployment: u64,
    journal: ViewJournalId,
    active: Option<Reservation>,
    #[cfg(test)]
    pub(super) fail_after_replace: bool,
    #[cfg(test)]
    pub(super) fail_before_rename: bool,
}

impl Bindings {
    pub(super) fn open(
        directory: &Path,
        journal: &vera_client::NativeWorker,
        journal_id: ViewJournalId,
    ) -> crate::Result<Self> {
        let mut bindings = Self {
            directory: directory.to_owned(),
            worker: journal.did().to_owned(),
            deployment: journal.deployment_id(),
            journal: journal_id,
            active: None,
            #[cfg(test)]
            fail_after_replace: false,
            #[cfg(test)]
            fail_before_rename: false,
        };
        let active_path = bindings.active_path();
        remove_staging(&active_path).map_err(|error| {
            failure(format_args!(
                "cannot remove Vera reservation staging file {}: {error}",
                active_path.with_extension("json.new").display()
            ))
        })?;
        bindings.active = bindings.read(&active_path, MAX_RECORD_BYTES)?;
        bindings.retire_advanced(journal.next_sequence())?;
        Ok(bindings)
    }

    pub(super) fn active(&self, sequence: u64) -> Option<&Reservation> {
        self.active
            .as_ref()
            .filter(|entry| entry.sequence == sequence)
    }

    pub(super) fn handoff(&self, id: AppAttemptId) -> crate::Result<Option<Handoff>> {
        let active = self.active.as_ref().filter(|entry| entry.id == id);
        let entry: Option<Handoff> = self.read(&self.handoff_path(id), MAX_HANDOFF_BYTES)?;
        if let Some(entry) = &entry {
            if entry.id != id
                || active.is_some_and(|active| {
                    entry.sequence != active.sequence
                        || !entry.matches_request(active.target, &active.calldata)
                })
            {
                return Err(failure(
                    "Vera handoff conflicts with its application reservation",
                ));
            }
        }
        Ok(entry)
    }

    pub(super) fn reserve(&mut self, entry: Reservation) -> crate::Result<()> {
        self.write(&self.active_path(), &entry, MAX_RECORD_BYTES)?;
        self.active = Some(entry);
        Ok(())
    }

    pub(super) fn confirm(
        &mut self,
        id: AppAttemptId,
        confirmation: BoundConfirmation,
    ) -> crate::Result<()> {
        let entry = self
            .active
            .as_ref()
            .filter(|entry| entry.id == id)
            .ok_or_else(|| failure("missing Vera application reservation"))?;
        if let Some(previous) = self.handoff(id)? {
            if previous.confirmation.submission != confirmation.submission {
                return Err(failure(
                    "Vera application submission changed before acknowledgment",
                ));
            }
        }
        self.write(
            &self.handoff_path(id),
            &Handoff {
                id,
                sequence: entry.sequence,
                target: entry.target,
                request_digest: request_digest(entry.target, &entry.calldata),
                confirmation,
            },
            MAX_HANDOFF_BYTES,
        )
    }

    pub(super) fn forget(&mut self, id: AppAttemptId) -> crate::Result<()> {
        self.remove(&self.handoff_path(id))
    }

    pub(super) fn retire_advanced(&mut self, sequence: u64) -> crate::Result<()> {
        let Some(entry) = &self.active else {
            return Ok(());
        };
        if entry.sequence > sequence {
            return Err(failure("invalid active Vera application reservation"));
        }
        if entry.sequence < sequence {
            if entry.sequence.checked_add(1) != Some(sequence) || self.handoff(entry.id)?.is_none()
            {
                return Err(failure(
                    "Vera SDK advanced without a durable application handoff",
                ));
            }
            self.remove(&self.active_path())?;
            self.active = None;
        }
        Ok(())
    }

    fn active_path(&self) -> PathBuf {
        self.directory.join("application-preparation.json")
    }

    fn handoff_path(&self, id: AppAttemptId) -> PathBuf {
        self.directory.join(format!(
            "application-handoff-{}.json",
            hex::encode(id.as_bytes())
        ))
    }

    fn read<T>(&self, path: &Path, limit: usize) -> crate::Result<Option<T>>
    where
        T: serde::de::DeserializeOwned,
    {
        let file = match File::open(path) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(failure(error)),
        };
        let mut bytes = Vec::new();
        file.take(limit as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(failure)?;
        if bytes.len() > limit {
            return Err(failure(
                "Vera application journal record exceeds its byte limit",
            ));
        }
        let stored: Stored<T> = serde_json::from_slice(&bytes).map_err(failure)?;
        if stored.version != VERSION
            || stored.worker != self.worker
            || stored.deployment != self.deployment
            || stored.journal != self.journal
        {
            return Err(failure(
                "Vera application journal belongs to another worker",
            ));
        }
        Ok(Some(stored.record))
    }

    fn write<T>(&self, path: &Path, entry: &T, limit: usize) -> crate::Result<()>
    where
        T: Serialize,
    {
        let bytes = serde_json::to_vec(&Stored {
            version: VERSION,
            worker: self.worker.clone(),
            deployment: self.deployment,
            journal: self.journal,
            record: entry,
        })
        .map_err(failure)?;
        if bytes.len() > limit {
            return Err(failure(
                "Vera application journal record exceeds its byte limit",
            ));
        }
        persist_before_rename(path, &bytes, || {
            #[cfg(test)]
            if self.fail_before_rename {
                return Err(std::io::Error::other(
                    "injected Vera reservation failure before rename",
                ));
            }
            Ok(())
        })?;
        #[cfg(test)]
        if self.fail_after_replace {
            return Err(failure(
                "injected failure after replacing the preparation file",
            ));
        }
        Ok(())
    }

    fn remove(&self, path: &Path) -> crate::Result<()> {
        fs::remove_file(path).map_err(failure)?;
        sync_directory(&self.directory)
    }
}

pub(super) fn sync_directory(directory: &Path) -> crate::Result<()> {
    #[cfg(unix)]
    File::open(directory)
        .and_then(|dir| dir.sync_all())
        .map_err(failure)?;
    #[cfg(not(unix))]
    let _ = directory;
    Ok(())
}
