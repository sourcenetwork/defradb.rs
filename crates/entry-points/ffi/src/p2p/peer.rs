use std::ffi::c_char;

use defra_p2p_adapter::peer;

use super::{drive, json, ok, peer_ops, run};
use crate::ffi_entry;
use crate::target::{go_string, split_comma_separated};
use crate::types::DefraResult;

/// Connects to the comma-separated peer addresses `peer_addresses`, each
/// `<peer id>@<ip>:<port>`.
///
/// # Safety
///
/// `peer_addresses` must be null or a valid null-terminated string.
pub unsafe fn defra_p2p_connect(
    node_ptr: usize,
    peer_addresses: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let addresses = split_comma_separated(&go_string(peer_addresses));
        ok(run(node_ptr, identity_ptr, None, |ops| async move {
            peer::connect(&*ops, &addresses).await
        }))
    }
}

/// Disconnects from the comma-separated peer addresses `peer_addresses`, each
/// `<peer id>@<ip>:<port>`.
///
/// # Safety
///
/// `peer_addresses` must be null or a valid null-terminated string.
pub unsafe fn defra_p2p_disconnect(
    node_ptr: usize,
    peer_addresses: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let addresses = split_comma_separated(&go_string(peer_addresses));
        ok(run(node_ptr, identity_ptr, None, |ops| async move {
            peer::disconnect(&*ops, &addresses).await
        }))
    }
}

/// Answers with the addresses other peers reach this node at, as a JSON
/// array of `<peer id>@<ip>:<port>`. A node without
/// P2P answers `null`, as Go's does, rather than an error.
pub fn defra_p2p_info(node_ptr: usize, identity_ptr: usize) -> DefraResult {
    ffi_entry! {
        match peer_ops(node_ptr, identity_ptr) {
            Ok(Some(ops)) => json(drive(ops, None, |ops| async move { peer::peer_info(&*ops).await })),
            Ok(None) => DefraResult::success("null"),
            Err(error) => error,
        }
    }
}

/// Answers with the peers the node is connected to as a JSON array.
pub fn defra_p2p_peer_list(node_ptr: usize, identity_ptr: usize) -> DefraResult {
    ffi_entry! {
        json(run(node_ptr, identity_ptr, None, |ops| async move {
            peer::active_peers(&*ops).await
        }))
    }
}

/// Authorizes the pinc peer `peer_id` to open an inbound connection to the
/// node while it is running, without a restart.
///
/// # Safety
///
/// `peer_id` must be null or a valid null-terminated string.
pub unsafe fn defra_p2p_allow_peer(
    node_ptr: usize,
    peer_id: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let peer_id = go_string(peer_id);
        ok(run(node_ptr, identity_ptr, None, |ops| async move {
            peer::allow_peer(&*ops, &peer_id).await
        }))
    }
}

/// Bars the pinc peer `peer_id` from the node in both directions while it is
/// running, without a restart.
///
/// # Safety
///
/// `peer_id` must be null or a valid null-terminated string.
pub unsafe fn defra_p2p_deny_peer(
    node_ptr: usize,
    peer_id: *const c_char,
    identity_ptr: usize,
) -> DefraResult {
    ffi_entry! {
        let peer_id = go_string(peer_id);
        ok(run(node_ptr, identity_ptr, None, |ops| async move {
            peer::deny_peer(&*ops, &peer_id).await
        }))
    }
}
