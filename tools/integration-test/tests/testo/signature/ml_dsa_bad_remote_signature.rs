//! A remote ML-DSA-65 signer that signs the wrong bytes, behind the C API:
//! the create is refused and leaves nothing behind.

use std::ffi::{c_char, c_int, CStr, CString};
use std::mem::size_of;
use std::ptr;
use std::sync::atomic::{AtomicBool, Ordering};

use crypto::keys::{ml_dsa::MlDsa65PrivateKey, PrivateKey as _};
use ffi::api::identity::{defra_identity_new_remote_sized, DefraRemoteIdentityOptions};
use ffi::block::defra_block_verify;
use ffi::collection::defra_collection_add;
use ffi::identities::defra_identity_free;
use ffi::node::{defra_node_close, defra_node_new};
use ffi::query::defra_query_execute;
use ffi::types::{defra_new_identity_result_free, defra_result_free, DefraResult, NodeInitOptions};
use serde_json::{json, Value};

const CREATE: &str = r#"mutation { add_User(input: {name: "A"}) { _docID } }"#;
const STORED: &str = "{ User { _docID } _commits { cid } }";

struct Signer {
    key: MlDsa65PrivateKey,
    /// Sign other bytes than the ones asked for.
    faulty: AtomicBool,
}

unsafe extern "C" fn sign(
    handle: usize,
    _did: *const c_char,
    _key_type: *const c_char,
    payload: *const u8,
    payload_len: usize,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> c_int {
    // SAFETY: the test keeps the boxed signer alive until the identity and the
    // node are gone, and the callback owns access to its buffers.
    let signer = unsafe { &*(handle as *const Signer) };
    let payload = unsafe { std::slice::from_raw_parts(payload, payload_len) };
    let signed = match signer.faulty.load(Ordering::SeqCst) {
        true => b"other bytes".as_slice(),
        false => payload,
    };
    let Ok(signature) = signer.key.sign(signed) else {
        return 1;
    };
    if signature.len() > capacity {
        return 1;
    }
    unsafe {
        ptr::copy_nonoverlapping(signature.as_ptr(), out, signature.len());
        *out_len = signature.len();
    }
    0
}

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

fn query(node: usize, request: &str) -> Value {
    let request = CString::new(request).unwrap();
    // SAFETY: the request is NUL-terminated and the other strings are null.
    let result =
        unsafe { defra_query_execute(node, request.as_ptr(), 0, ptr::null(), ptr::null()) };
    serde_json::from_str(&take(result).unwrap()).unwrap()
}

#[test]
#[mantra_macros::req_test("defra.signature.ml_dsa_verified")]
fn a_remote_ml_dsa_signature_over_other_bytes_refuses_the_create() {
    defra_core::block::go_verifiable_policy::allow_non_go_verifiable_signing(true);

    let signer = Box::new(Signer {
        key: MlDsa65PrivateKey::from_bytes(&[85; 32]).unwrap(),
        faulty: AtomicBool::new(false),
    });
    let public = signer.key.public_key();
    let did = CString::new(public.did().unwrap().as_str()).unwrap();
    let public_hex = CString::new(hex::encode(public.raw())).unwrap();
    let key_type = c"mldsa65";
    let options = DefraRemoteIdentityOptions {
        key_type: key_type.as_ptr(),
        public_key_hex: public_hex.as_ptr(),
        public_key: ptr::null(),
        public_key_len: 0,
        signer_handle: ptr::from_ref(signer.as_ref()) as usize,
        sign: Some(sign),
        sign_async: None,
    };
    // SAFETY: the DID and the options' strings are NUL-terminated.
    let mut identity = unsafe {
        defra_identity_new_remote_sized(
            did.as_ptr(),
            &options,
            size_of::<DefraRemoteIdentityOptions>() as u32,
        )
    };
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
    take(unsafe { defra_collection_add(node, c"type User { name: String }".as_ptr(), 0) }).unwrap();
    let before = query(node, STORED);
    assert_eq!(before["data"]["User"], json!([]));

    signer.faulty.store(true, Ordering::SeqCst);
    let refused = query(node, CREATE);
    assert!(
        refused["errors"]
            .to_string()
            .contains("signature verification failed"),
        "{refused}"
    );
    assert_eq!(query(node, STORED), before);

    signer.faulty.store(false, Ordering::SeqCst);
    let created = query(node, CREATE);
    let doc_id = created["data"]["add_User"][0]["_docID"].as_str().unwrap();
    let commits = query(
        node,
        &format!(r#"{{ _commits(docID: "{doc_id}") {{ cid }} }}"#),
    );
    let cid = commits["data"]["_commits"][0]["cid"].as_str().unwrap();
    let cid = CString::new(cid).unwrap();
    // SAFETY: every string is NUL-terminated.
    let verified = take(unsafe {
        defra_block_verify(
            node,
            key_type.as_ptr(),
            public_hex.as_ptr(),
            cid.as_ptr(),
            0,
        )
    });
    assert_eq!(verified, Ok("Block's signature verified.".to_owned()));

    take(defra_node_close(node)).unwrap();
    defra_identity_free(identity.identity_ptr);
    // SAFETY: `identity` came from the C API and is freed once.
    unsafe { defra_new_identity_result_free(&mut identity) };
}
