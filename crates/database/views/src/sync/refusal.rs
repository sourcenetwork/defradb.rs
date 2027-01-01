//! Why a received view block, or the version it is part of, is refused
//! (`defra.view.sync.admission.invalid`, `.header_fits_view`,
//! `.parents_once`, `.complete`).

use cid::Cid;

/// Why a received version is not admitted from the peer that sent it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Refusal {
    /// A block's bytes do not hash to the CID it was sent as.
    #[error("block {cid} does not match its CID")]
    CidMismatch {
        /// The CID it was sent as.
        cid: Cid,
    },
    /// A group header is not canonical, names its parents twice or out of
    /// order, or does not fit the view.
    #[error("group header {cid} is invalid: {reason}")]
    Header {
        /// The header's CID.
        cid: Cid,
        /// Why.
        reason: String,
    },
    /// A group header is of another view definition than the pull's.
    #[error("group header {cid} is of view definition {found}, not {expected}")]
    HeaderDefinition {
        /// The header's CID.
        cid: Cid,
        /// The definition it names.
        found: Cid,
        /// The pull's definition.
        expected: Cid,
    },
    /// A view item is not canonical, or is not one of its version's.
    #[error("view item {cid} of group header {header} is invalid: {reason}")]
    Item {
        /// The item's CID.
        cid: Cid,
        /// The header it names.
        header: Cid,
        /// Why.
        reason: String,
    },
    /// A view item is of a version that was refused already.
    #[error("view item {cid} is of group header {header}, whose version was refused")]
    OfRefused {
        /// The item's CID.
        cid: Cid,
        /// The header it names.
        header: Cid,
    },
    /// A view item's own bytes are not a canonical item, so the version it is
    /// of is not known.
    #[error("view item {cid} is invalid: {reason}")]
    ItemBytes {
        /// The item's CID.
        cid: Cid,
        /// Why.
        reason: String,
    },
    /// The peer's view-level tree names blocks it did not send.
    #[error(
        "the peer did not send {count} of the blocks its view-level tree names, such as {cid}"
    )]
    NotSent {
        /// One of them.
        cid: Cid,
        /// How many it did not send.
        count: usize,
    },
    /// A block sits at a position of the peer's view-level tree that is not
    /// its own: another group's, or another index.
    #[error("block {cid} is not the one its position {index} of its group names")]
    Misplaced {
        /// The block's CID.
        cid: Cid,
        /// The position's output index.
        index: u32,
    },
    /// The peer did not send every block of the version.
    #[error("group header {header} names {count} items; the peer sent {sent}")]
    Incomplete {
        /// The version's header.
        header: Cid,
        /// The items it names.
        count: u64,
        /// The items the peer sent.
        sent: usize,
    },
}
