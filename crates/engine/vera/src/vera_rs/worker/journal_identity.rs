use std::fs::File;
use std::io::{ErrorKind, Read};
use std::path::Path;

use acp::ViewJournalId;
use serde::{Deserialize, Serialize};

use super::failure;
use crate::vera_rs::outcome_note::{persist, remove_staging};

const VERSION: u8 = 1;
const MAX_IDENTITY_BYTES: usize = 4096;
const FILE: &str = "application-journal-identity.json";

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredIdentity {
    version: u8,
    id: ViewJournalId,
    worker: String,
    deployment: u64,
}

/// Called while the SDK holds its exclusive directory lock.
pub(super) fn open(
    directory: &Path,
    worker: &vera_client::NativeWorker,
) -> crate::Result<ViewJournalId> {
    let path = directory.join(FILE);
    remove_staging(&path).map_err(|error| {
        failure(format_args!(
            "cannot remove Vera journal identity staging file for {}: {error}",
            path.display()
        ))
    })?;
    match File::open(&path) {
        Ok(file) => {
            let mut bytes = Vec::new();
            file.take(MAX_IDENTITY_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
                .map_err(failure)?;
            if bytes.len() > MAX_IDENTITY_BYTES {
                return Err(failure("Vera journal identity exceeds its byte limit"));
            }
            let stored: StoredIdentity = serde_json::from_slice(&bytes).map_err(failure)?;
            if stored.version != VERSION
                || stored.worker != worker.did()
                || stored.deployment != worker.deployment_id()
            {
                return Err(failure("Vera journal identity belongs to another worker"));
            }
            Ok(stored.id)
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {
            // The SDK nonce helper samples independent bytes from the OS.
            let random = vera_client::random_policy_nonce().0;
            let mut nonce = [0; 16];
            nonce.copy_from_slice(&random[..16]);
            let id = ViewJournalId::from_bytes(nonce);
            let stored = StoredIdentity {
                version: VERSION,
                id,
                worker: worker.did().to_owned(),
                deployment: worker.deployment_id(),
            };
            let bytes = serde_json::to_vec(&stored).map_err(failure)?;
            persist(&path, &bytes)?;
            Ok(id)
        }
        Err(error) => Err(failure(error)),
    }
}
