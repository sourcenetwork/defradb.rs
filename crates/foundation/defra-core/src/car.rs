//! CAR checkpoint notices and payload limits shared by compaction and sync.

use cid::Cid;

/// Maximum block payload bytes collected for a CAR response (60 MiB).
///
/// pinc's CAR reply limit (`defra_pinc::services::MAX_CAR_SIZE`) is 64 MiB.
/// The payload budget stays below it
/// so CAR and stream framing fit, without truncating a document whose two
/// immutable values each fit on their own but together exceed 16 MiB (#1997).
pub const CAR_MAX_REPLY_BYTES: usize = 60 * 1024 * 1024;

/// Maximum evidence in one CAR checkpoint notice. The reply has a separate
/// 4 MiB framing margin above its block payload budget.
pub const CAR_MAX_CHECKPOINT_BYTES: usize = 2 * 1024 * 1024;

/// What replaced a missing block. The receiver must verify the evidence and
/// its relationship to the requested document before using this notice.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CarCheckpoint {
    pub missing: Cid,
    pub cut: Cid,
    pub evidence: Vec<u8>,
}
