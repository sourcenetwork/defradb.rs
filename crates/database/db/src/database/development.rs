//! Development mode: the operations only a node started in development mode
//! serves, and the one check each of them makes, whatever the caller.

use storage::corekv::Store;

use super::DB;
use crate::error::{Error, Result};

/// An operation only a node in development mode serves.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DevelopmentOperation {
    /// The store's keys handed to a caller (Go's `PrintDump`).
    Dump,
    /// Every collection deleted at once.
    Purge,
    /// A backup export (Go's `BasicExport`).
    BackupExport,
    /// A backup import (Go's `BasicImport`).
    BackupImport,
    /// A lens module read from a file on the node's disk.
    LensFilePath,
}

impl DevelopmentOperation {
    /// What a node out of development mode answers when asked for it.
    pub fn refusal(self) -> &'static str {
        match self {
            Self::Dump => "dump is only available in development mode",
            Self::Purge => "cannot purge database when development mode is disabled",
            Self::BackupExport | Self::BackupImport => {
                "operation not permitted whilst development mode is disabled"
            }
            Self::LensFilePath => {
                "file path not allowed: a lens module is read from a file path only in \
                 development mode; use inline module bytes instead"
            }
        }
    }
}

impl<S> DB<S>
where
    S: Store,
{
    /// Refuses `operation` unless the database runs in development mode.
    pub(crate) fn require_development(&self, operation: DevelopmentOperation) -> Result<()> {
        match self.options.development {
            true => Ok(()),
            false => Err(Error::DevelopmentModeRequired(operation)),
        }
    }
}
