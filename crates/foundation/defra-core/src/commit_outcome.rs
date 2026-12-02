//! What a caller may conclude about a write once its commit has answered.
//!
//! This is the typed decision, made where the storage engine answers. The wire
//! carries it as `query::txn::WriteOutcome`, which converts it in one place
//! (`defra.txn.commit_outcome`).

/// A commit's class, from the engine to the query layer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CommitOutcome {
    /// Durable and visible to every later transaction.
    Committed,
    /// Nothing the transaction wrote is durable or visible: running it again
    /// cannot apply it twice.
    NotCommitted,
    /// The node cannot know whether the commit is durable: a resend may
    /// apply it twice, and only a read after the node recovers can tell.
    Indeterminate,
}

/// The CLI's exit status for a failure of this class: 3 for an aborted
/// write, 4 for an indeterminate one. 1 stays the status of an error with
/// no class, and 2 is clap's usage error (`defra.txn.commit_outcome.cli_exit`).
impl CommitOutcome {
    pub fn exit_code(self) -> u8 {
        match self {
            Self::Committed => 0,
            Self::NotCommitted => 3,
            Self::Indeterminate => 4,
        }
    }
}
