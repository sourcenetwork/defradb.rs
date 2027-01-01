//! How a view-only peer's switch is listed (`defra.view.sync.view_only.switch_status`):
//! a build whose `Reason` says what it waits on and whose `Pending` counts
//! the versions still to admit.

use crate::eligibility::SyncRefusal;

/// The `Reason` of a switch to the definition `view_cid` while no connected
/// peer serves it.
pub fn waiting_for_peer(view_cid: &str) -> String {
    format!(
        "switching to definition {view_cid}: waiting for a peer that serves definition {view_cid}"
    )
}

/// The `Reason` of a switch to the definition `view_cid` while a pull runs:
/// `admitted` of the answer's `count` entries are admitted into the new
/// build or superseded there.
pub fn pulling(view_cid: &str, admitted: u64, count: u64) -> String {
    format!("switching to definition {view_cid}: {admitted} of {count} versions admitted")
}

/// The `Reason` of a switch to the definition `view_cid` while the view does
/// not sync on this node for `refusal`, so nothing is pulled.
pub fn refused(view_cid: &str, refusal: &SyncRefusal) -> String {
    format!("switching to definition {view_cid}: {refusal}")
}

/// `reason` after an attempt that found the invalid block `cid` in the
/// answer of the peer `peer`.
pub fn with_invalid_block(reason: &str, cid: &str, peer: &str) -> String {
    format!("{reason}, invalid block {cid} from peer {peer}")
}

/// A switch's `Pending` as its action's progress value stores it.
pub fn encode_pending(pending: u64) -> [u8; 8] {
    pending.to_be_bytes()
}

/// The `Pending` a stored progress value holds, if it is one.
pub fn decode_pending(bytes: &[u8]) -> Option<u64> {
    bytes.try_into().ok().map(u64::from_be_bytes)
}
