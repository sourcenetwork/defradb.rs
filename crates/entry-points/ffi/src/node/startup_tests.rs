//! Which stores and features a node starts with, its identity without
//! signing, and how its handle ends.

use std::ffi::CStr;

use super::*;
use crate::identities::{defra_identity_free, defra_identity_new};
use crate::state::NODES;
use crate::test_support::{close, cstr, err, local_options, node, node_with};
use crate::types::defra_new_node_result_free;

fn refused(options: NodeInitOptions) -> String {
    let mut result = unsafe { defra_node_new(options) };
    assert_eq!(result.status, 1, "the node must not start");
    let error = unsafe { CStr::from_ptr(result.error) }
        .to_string_lossy()
        .into_owned();
    unsafe { defra_new_node_result_free(&mut result) };
    error
}

#[test]
fn the_stores_regolith_replaced_are_refused() {
    let directory = tempfile::tempdir().unwrap();
    let path = cstr(&directory.path().to_string_lossy());
    for name in ["lark", "redb", "fjall", "rocksdb", "leveldb"] {
        let store_type = cstr(name);
        let error = refused(NodeInitOptions {
            db_path: path.as_ptr(),
            store_type: store_type.as_ptr(),
            ..local_options()
        });
        assert!(error.contains(name), "{name}: {error}");
    }
}

#[test]
fn regolith_badger_and_memory_start_a_node() {
    for name in ["regolith", "badger", "memory", ""] {
        let directory = tempfile::tempdir().unwrap();
        let path = cstr(&directory.path().to_string_lossy());
        let store_type = cstr(name);
        let node = node_with(NodeInitOptions {
            db_path: path.as_ptr(),
            store_type: store_type.as_ptr(),
            ..local_options()
        });
        close(node);
    }
}

#[test]
fn two_nodes_run_side_by_side_under_their_own_handles() {
    let first = node();
    let second = node();
    assert_ne!(first, second);
    close(first);
    close(second);
}

#[test]
fn a_closed_node_cannot_be_closed_again() {
    let node = node();
    close(node);
    let error = err(defra_node_close(node));
    assert!(error.contains("invalid"), "{error}");
}

#[test]
fn an_identity_without_signing_names_the_node_and_signs_nothing() {
    let identity = unsafe { defra_identity_new(std::ptr::null()) }.identity_ptr;
    let node = node_with(NodeInitOptions {
        identity_ptr: identity,
        disable_signing: 1,
        ..local_options()
    });
    assert_eq!(
        NODES.get(node, |state| (
            state.identity_did().is_some(),
            state.signing_enabled
        )),
        Some((true, false))
    );
    close(node);
    defra_identity_free(identity);
}

#[test]
fn an_identity_option_that_is_not_an_identity_handle_fails() {
    let error = refused(NodeInitOptions {
        identity_ptr: usize::MAX,
        ..local_options()
    });
    assert!(error.contains("identity_ptr"), "{error}");
}

#[cfg(not(feature = "p2p"))]
#[test]
fn p2p_without_the_p2p_feature_fails() {
    let error = refused(NodeInitOptions {
        disable_p2p: 0,
        ..local_options()
    });
    assert!(error.contains("p2p feature"), "{error}");
}

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_go_chain")]
fn every_go_chain_acp_option_is_refused() {
    let value = cstr("legacy-value");
    let cases = [
        NodeInitOptions {
            remote_dac_log_id: value.as_ptr(),
            ..local_options()
        },
        NodeInitOptions {
            remote_dac_grpc_address: value.as_ptr(),
            ..local_options()
        },
        NodeInitOptions {
            remote_dac_comet_rpc_address: value.as_ptr(),
            ..local_options()
        },
        NodeInitOptions {
            vera_chain_id: value.as_ptr(),
            ..local_options()
        },
    ];
    for (slot, options) in cases.into_iter().enumerate() {
        assert_eq!(
            refused(options),
            "not supported yet: Go's chain ACP options (remote_dac_ and vera_chain_id); for \
             remote document ACP set document_acp_type \"vera\" and the vera_ options",
            "slot {slot}"
        );
    }
}

/// An empty string in a Go-chain slot is what an older caller passes for
/// "unset", so it starts a node.
#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_go_chain")]
fn empty_go_chain_slots_are_unset() {
    let empty = cstr("");
    let node = node_with(NodeInitOptions {
        remote_dac_grpc_address: empty.as_ptr(),
        vera_chain_id: empty.as_ptr(),
        ..local_options()
    });
    close(node);
}

#[cfg(not(feature = "vera"))]
#[test]
fn vera_without_the_vera_feature_fails() {
    for acp_type in ["vera", "remote"] {
        let acp_type = cstr(acp_type);
        assert_eq!(
            refused(NodeInitOptions {
                document_acp_type: acp_type.as_ptr(),
                ..local_options()
            }),
            "this build does not include Vera ACP; rebuild with the vera feature"
        );
    }
}
