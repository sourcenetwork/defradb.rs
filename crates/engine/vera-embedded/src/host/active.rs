//! Where a backup's active device moved to, as its host keeps it.
//!
//! A backup dials the active device at the address its host configured. An
//! active device that starts on another address announces the new one, and
//! the backup reports it (`EmbeddedNode::active_moved` in vera.rs, "An
//! active device that moved"), but Vera stores nothing. The host keeps it
//! in a record of its own in the node's directory, beside Vera's files, and
//! a later start dials the recorded address in place of the configured one,
//! so a backup that restarted on another port, which the active device's
//! host no longer reaches, finds the active device by itself.
//!
//! The record is keyed by the configured address it replaces: a device
//! configured for another active device, as after a switch, dials that
//! device's address and ignores the record. It is replaced whole, so a
//! crash leaves the old record or the new one. Each write stages its record
//! in a file of its own, so writes that overlap, as of two
//! [`HostedNode::active_moved`] calls, each publish a whole record. A crash
//! may leave a staged file behind, which nothing reads.
//!
//! Modeled by proofs/tla/EmbeddedVeraActiveAddress.tla.

use std::fs::{self, File};
use std::io::{ErrorKind, Write as _};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use futures::future::{pending, BoxFuture, FutureExt as _};

use super::held::Watch;
use super::{HostConfig, HostDevice, HostError, HostedNode};

/// The record's name in the node's directory.
const RECORD: &str = "host-active.json";
/// The name a new record is written under before it replaces the old one,
/// followed by the write's number.
const STAGING: &str = "host-active.json.new";

/// The number of the process's next record write, which names its staged
/// file.
static WRITES: AtomicU64 = AtomicU64::new(0);

/// The address an active device announced in place of the one its backup's
/// host configured.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Moved {
    /// The active device's address as the host configured it.
    pub configured: SocketAddr,
    /// The address the active device last announced in its place.
    pub announced: SocketAddr,
}

/// The address a backup whose host configured `configured` for its active
/// device dials: the announced one, when `record` replaces that address
/// (proofs/tla/EmbeddedVeraActiveAddress.tla, KeyedRecord).
pub(super) fn dialed(configured: SocketAddr, record: Option<Moved>) -> SocketAddr {
    match record {
        Some(moved) if moved.configured == configured => moved.announced,
        _ => configured,
    }
}

/// `device` as a start dials it: a backup's active device, and that
/// device's entry among the account's devices, at the recorded address
/// (StartsFromRecord). Other devices dial nobody by this record.
pub(super) fn applied(device: &HostDevice, record: Option<Moved>) -> HostDevice {
    let HostDevice::Backup {
        record: genesis,
        active,
        switching,
    } = device
    else {
        return device.clone();
    };
    let dials = dialed(*active, record);
    let switching = switching.clone().map(|mut switching| {
        for listed in &mut switching.devices {
            listed.address = dialed(listed.address, record);
        }
        switching
    });
    HostDevice::Backup {
        record: genesis.clone(),
        active: dials,
        switching,
    }
}

/// The record a start of `config`'s device dials by: a backup's, `None` for
/// the other devices, which dial nobody by it and so do not read it.
pub(super) fn recorded(config: &HostConfig) -> Result<Option<Moved>, HostError> {
    match config.device {
        HostDevice::Backup { .. } => load(&config.data_dir),
        HostDevice::Alone | HostDevice::Active { .. } => Ok(None),
    }
}

/// The record in `directory`, `None` when there is none.
fn load(directory: &Path) -> Result<Option<Moved>, HostError> {
    let bytes = match fs::read(directory.join(RECORD)) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(HostError::ActiveRecordUnreadable(error)),
    };
    serde_json::from_slice(&bytes).map(Some).map_err(|error| {
        HostError::ActiveRecordUnreadable(std::io::Error::new(ErrorKind::InvalidData, error))
    })
}

/// Replace the record in `directory` with `moved`, durably, so a crash
/// leaves the old record or the new one and never part of either.
pub(super) fn store(directory: &Path, moved: Moved) -> std::io::Result<()> {
    Staged::open(directory)?.publish(moved)
}

/// A record write's staged file, of its own (proofs/tla/
/// EmbeddedVeraActiveRecord.tla, OwnStaging): another write never opens,
/// truncates or renames it.
struct Staged {
    directory: PathBuf,
    path: PathBuf,
    file: File,
}

impl Staged {
    fn open(directory: &Path) -> std::io::Result<Self> {
        let write = WRITES.fetch_add(1, Ordering::Relaxed);
        let path = directory.join(format!("{STAGING}.{write}"));
        Ok(Self {
            directory: directory.to_path_buf(),
            file: File::create(&path)?,
            path,
        })
    }

    /// Write `moved` to the staged file and rename it over the record.
    fn publish(mut self, moved: Moved) -> std::io::Result<()> {
        self.file.write_all(&serde_json::to_vec(&moved)?)?;
        self.file.sync_all()?;
        drop(self.file);
        fs::rename(&self.path, self.directory.join(RECORD))?;
        #[cfg(unix)]
        File::open(&self.directory)?.sync_all()?;
        Ok(())
    }
}

impl HostedNode {
    /// The address the active device last announced to this backup, or
    /// `None` before an announcement and on the active device.
    pub async fn active_address(&self) -> crate::Result<Option<SocketAddr>> {
        let slot = self.held.read().await;
        Ok(slot
            .node
            .as_ref()
            .ok_or(HostError::NotRunning)?
            .active_address())
    }

    /// Wait for a verified announcement on the running backup, even if
    /// the address is unchanged. Returns None when the host stops.
    pub async fn wait_for_active_address(&self) -> Option<SocketAddr> {
        self.held
            .watch(|node, _| -> Watch<'_, SocketAddr> { Box::pin(node.wait_for_active_address()) })
            .await
    }

    /// Resolves when the active device announces an address other than the
    /// one this backup dials, with that address, once the host's record in
    /// the node's directory holds it: the next start dials it in place of
    /// the configured address (RecordsFirst). It watches whichever node
    /// runs, across switches, never resolves while the node is the active
    /// device, and resolves to `None` once the node is stopped. A record
    /// that cannot be written fails with [`HostError::ActiveRecord`], and
    /// the next start dials the address it dialed before.
    pub async fn active_moved(&self) -> Option<crate::Result<SocketAddr>> {
        let (configured, announced) = self
            .held
            .watch(|node, device| -> Watch<'_, (SocketAddr, SocketAddr)> {
                let HostDevice::Backup { active, .. } = device else {
                    return Box::pin(pending());
                };
                let configured = *active;
                let known = dialed(configured, self.moved.load_clone());
                Box::pin(
                    node.active_moved(known)
                        .map(move |announced| (configured, announced)),
                )
            })
            .await?;
        let moved = Moved {
            configured,
            announced,
        };
        let directory = self.config.data_dir.clone();
        let written: BoxFuture<'_, _> =
            Box::pin(self.edge.spawn_blocking(move || store(&directory, moved)));
        Some(match written.await {
            Ok(Ok(())) => {
                self.moved.store(Some(moved));
                Ok(announced)
            }
            Ok(Err(error)) => Err(HostError::ActiveRecord(error).into()),
            Err(error) => Err(HostError::Runtime(error).into()),
        })
    }
}

#[cfg(test)]
mod tests {
    use vera_node::{Device, DeviceKey, Switching};

    use super::*;

    fn address(port: u16) -> SocketAddr {
        SocketAddr::from(([127, 0, 0, 1], port))
    }

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn a_record_replaces_only_the_address_it_was_recorded_for() {
        let moved = Moved {
            configured: address(1),
            announced: address(2),
        };
        assert_eq!(dialed(address(1), Some(moved)), address(2));
        assert_eq!(
            dialed(address(3), Some(moved)),
            address(3),
            "a device configured for another active device ignores the record"
        );
        assert_eq!(dialed(address(1), None), address(1));
    }

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn a_backup_starts_against_the_recorded_address() {
        let laptop = DeviceKey::generate().unwrap().public_key();
        let other = DeviceKey::generate().unwrap().public_key();
        let device = HostDevice::Backup {
            record: vec![1, 2, 3],
            active: address(1),
            switching: Some(Switching::new(
                DeviceKey::generate().unwrap(),
                vec![
                    Device {
                        key: laptop.clone(),
                        address: address(1),
                    },
                    Device {
                        key: other.clone(),
                        address: address(4),
                    },
                ],
            )),
        };
        let moved = Moved {
            configured: address(1),
            announced: address(2),
        };
        let HostDevice::Backup {
            active, switching, ..
        } = applied(&device, Some(moved))
        else {
            panic!("a backup stays a backup");
        };
        assert_eq!(active, address(2));
        let listed = switching.unwrap().devices;
        assert_eq!(listed[0].address, address(2), "the moved device");
        assert_eq!(listed[1].address, address(4), "another device");
        assert_eq!(applied(&HostDevice::Alone, Some(moved)), HostDevice::Alone);
    }

    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn a_stored_record_is_read_back_and_an_unfinished_write_leaves_the_old_one() {
        let directory = tempfile::tempdir().unwrap();
        assert_eq!(load(directory.path()).unwrap(), None);
        let first = Moved {
            configured: address(1),
            announced: address(2),
        };
        store(directory.path(), first).unwrap();
        assert_eq!(load(directory.path()).unwrap(), Some(first));
        // A crash before the rename leaves a staged record behind.
        let crashed = Staged::open(directory.path()).unwrap();
        fs::write(&crashed.path, b"{\"configured\":").unwrap();
        assert_eq!(load(directory.path()).unwrap(), Some(first));
        let second = Moved {
            configured: address(1),
            announced: address(3),
        };
        store(directory.path(), second).unwrap();
        assert_eq!(load(directory.path()).unwrap(), Some(second));
    }

    /// Two writes overlap: one opens its staged file, the other writes and
    /// publishes a whole record, then the first writes and publishes. Both
    /// succeed and the record is whole, the last one published.
    #[test]
    #[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
    fn overlapping_writes_each_publish_a_whole_record() {
        let directory = tempfile::tempdir().unwrap();
        let first = Moved {
            configured: address(1),
            announced: address(2),
        };
        let second = Moved {
            configured: address(1),
            announced: address(30_000),
        };
        let opened = Staged::open(directory.path()).unwrap();
        store(directory.path(), second).unwrap();
        assert_eq!(load(directory.path()).unwrap(), Some(second));
        opened
            .publish(first)
            .expect("the first write publishes its own staged record");
        assert_eq!(load(directory.path()).unwrap(), Some(first));
    }
}
