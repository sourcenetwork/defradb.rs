//! Development mode: the operations only a node started in development mode
//! serves, and the one check each of them makes, whatever the caller.

use defra_core::RequestContext;

use super::DB;
use crate::error::{Error, Result};

/// An operation only a node in development mode serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevelopmentOperation {
    /// The store's keys handed to a caller (Go's `PrintDump`).
    Dump,
    /// A block backup export, when node access control is off.
    BackupExport,
    /// A block backup import, when node access control is off.
    BackupImport,
    /// Creating, listing or purging store backups, when node access control
    /// is off.
    BackupStore,
    /// A lens module read from a file on the node's disk.
    LensFilePath,
    /// An operation a peer asks for over the P2P management channel, when node
    /// access control is off.
    P2pManagement,
    /// An operation of the node API a peer asks for, when node access control
    /// is off.
    P2pApi,
}

impl DevelopmentOperation {
    /// What `context`, which requires node access control, asks for: an
    /// operation of the node API when a peer sent it, else one of the
    /// management channel.
    pub(crate) fn of_required(context: &RequestContext) -> Self {
        match context.remote_peer() {
            Some(_) => Self::P2pApi,
            None => Self::P2pManagement,
        }
    }

    /// Whether this is an operation only asked for from another node.
    pub(crate) fn is_remote(self) -> bool {
        matches!(self, Self::P2pManagement | Self::P2pApi)
    }

    /// What a node out of development mode answers when asked for it.
    pub fn refusal(self) -> &'static str {
        match self {
            Self::Dump => "dump is only available in development mode",
            Self::BackupExport | Self::BackupImport | Self::BackupStore => {
                "operation not permitted whilst development mode is disabled"
            }
            Self::LensFilePath => {
                "file path not allowed: a lens module is read from a file path only in \
                 development mode; use inline module bytes instead"
            }
            Self::P2pManagement => defra_core::P2P_MANAGEMENT_REFUSED,
            Self::P2pApi => defra_core::P2P_API_REFUSED,
        }
    }
}

impl DB {
    /// Refuses `operation` unless the database runs in development mode.
    pub(crate) fn require_development(&self, operation: DevelopmentOperation) -> Result<()> {
        match self.options.development {
            true => Ok(()),
            false => Err(Error::DevelopmentModeRequired(operation)),
        }
    }
}
