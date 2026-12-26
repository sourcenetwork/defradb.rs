//! A hybrid-signed block through the C API's block verification, on a node
//! handle and on a transaction handle.

use std::ffi::{c_char, CStr, CString};
use std::ptr;

use crypto::keys::hybrid::Ed25519MlDsa65PrivateKey;
use crypto::keys::PrivateKey as _;
use ffi::block::defra_block_verify;
use ffi::collection::defra_collection_add;
use ffi::identities::{defra_identity_free, defra_identity_new, defra_node_identity};
use ffi::node::{defra_node_close, defra_node_new};
use ffi::query::defra_query_execute;
use ffi::txn::{defra_transaction_create, defra_transaction_discard};
use ffi::types::{defra_result_free, DefraResult, NodeInitOptions};
use serde_json::Value;

const KEY_TYPE: &CStr = c"ed25519-mldsa65";

/// The value of a call, or its error, with its strings freed.
fn take(mut result: DefraResult) -> Result<String, String> {
    let text = |ptr: *const c_char| match ptr.is_null() {
        true => String::new(),
        // SAFETY: a result's strings are NUL-terminated until it is freed.
        false => unsafe { CStr::from_ptr(ptr) }.to_str().unwrap().to_owned(),
    };
    let outcome = match result.status {
        1 => Err(text(result.error)),
        _ => Ok(text(result.value)),
    };
    // SAFETY: `result` came from the C API and is freed once.
    unsafe { defra_result_free(&mut result) };
    outcome
}

fn json(result: DefraResult) -> Value {
    serde_json::from_str(&take(result).unwrap()).unwrap()
}

fn query(node: usize, request: &str) -> Value {
    let request = CString::new(request).unwrap();
    // SAFETY: the request is NUL-terminated and the other strings are null.
    json(unsafe { defra_query_execute(node, request.as_ptr(), 0, ptr::null(), ptr::null()) })
}

fn verify(handle: usize, public_key: &CStr, cid: &CStr) -> Result<String, String> {
    // SAFETY: every string is NUL-terminated.
    take(unsafe {
        defra_block_verify(
            handle,
            KEY_TYPE.as_ptr(),
            public_key.as_ptr(),
            cid.as_ptr(),
            0,
        )
    })
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_block_signature")]
fn a_hybrid_block_verifies_on_a_node_and_in_a_transaction() {
    defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

    // SAFETY: the key type is NUL-terminated.
    let identity = unsafe { defra_identity_new(KEY_TYPE.as_ptr()) };
    assert_eq!(identity.status, 0);
    // SAFETY: the options hold no strings.
    let node = unsafe {
        defra_node_new(NodeInitOptions {
            disable_p2p: 1,
            identity_ptr: identity.identity_ptr,
            ..NodeInitOptions::default()
        })
    };
    assert_eq!(node.status, 0);
    let node = node.node_ptr;

    // SAFETY: the SDL is NUL-terminated.
    json(unsafe { defra_collection_add(node, c"type User { name: String }".as_ptr(), 0) });
    let created = query(
        node,
        r#"mutation { add_User(input: {name: "A"}) { _docID } }"#,
    );
    let doc_id = created["data"]["add_User"][0]["_docID"].as_str().unwrap();
    let commits = query(
        node,
        &format!(r#"{{ _commits(docID: "{doc_id}") {{ cid }} }}"#),
    );
    let cid = commits["data"]["_commits"][0]["cid"].as_str().unwrap();
    let cid = CString::new(cid).unwrap();
    let public_key = json(defra_node_identity(node));
    let public_key = CString::new(public_key["PublicKey"].as_str().unwrap()).unwrap();
    // A valid composite key that signed nothing here.
    let stranger = Ed25519MlDsa65PrivateKey::from_bytes(&[9; 64]).unwrap();
    let stranger = CString::new(hex::encode(stranger.public_key().raw())).unwrap();

    let txn = defra_transaction_create(node, 0);
    assert_eq!(txn.status, 0);
    for handle in [node, txn.txn_ptr] {
        assert_eq!(
            verify(handle, &public_key, &cid),
            Ok("Block's signature verified.".to_owned())
        );
        verify(handle, &stranger, &cid).unwrap_err();
    }

    defra_transaction_discard(txn.txn_ptr);
    take(defra_node_close(node)).unwrap();
    defra_identity_free(identity.identity_ptr);
}
