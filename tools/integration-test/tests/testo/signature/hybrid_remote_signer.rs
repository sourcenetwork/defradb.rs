use std::ffi::{c_char, c_int, CStr, CString};
use std::mem::size_of;
use std::ptr;
use std::sync::Arc;

use crypto::keys::hybrid::Ed25519MlDsa65PrivateKey;
use crypto::keys::PrivateKey;
use defra_core::signing::get_identity;
use ffi::api::identity::{defra_identity_new_remote_sized, DefraRemoteIdentityOptions};
use ffi::identities::defra_identity_free;
use ffi::remote_signer::defra_remote_sign_complete;
use ffi::types::defra_new_identity_result_free;

const OVERSIZED: &[u8] = b"report an oversized signature";

unsafe extern "C" fn sign_sync(
    handle: usize,
    _did: *const c_char,
    _key_type: *const c_char,
    payload: *const u8,
    payload_len: usize,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> c_int {
    // SAFETY: the test retains the boxed key, and the callback owns access to its buffers.
    let key = unsafe { &*(handle as *const Ed25519MlDsa65PrivateKey) };
    let payload = unsafe { std::slice::from_raw_parts(payload, payload_len) };
    if payload == OVERSIZED {
        unsafe { *out_len = 3374 };
        return 0;
    }
    let Ok(signature) = key.sign(payload) else {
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

unsafe extern "C" fn sign_async(
    handle: usize,
    _did: *const c_char,
    _key_type: *const c_char,
    payload: *const u8,
    payload_len: usize,
    completion: usize,
) -> c_int {
    // SAFETY: the key and payload stay live for the full callback.
    let key = unsafe { &*(handle as *const Ed25519MlDsa65PrivateKey) };
    let payload = unsafe { std::slice::from_raw_parts(payload, payload_len) };
    let Ok(mut signature) = key.sign(payload) else {
        return 1;
    };
    if payload == OVERSIZED {
        signature.push(0);
    }
    defra_remote_sign_complete(completion, 0, signature.as_ptr(), signature.len())
}

#[test]
#[mantra_macros::req_test("defra.signature.hybrid_remote_signer")]
fn hybrid_remote_signers_accept_full_length_keys_and_signatures() {
    let mut seeds = [0u8; 64];
    seeds[..32].fill(84);
    seeds[32..].fill(95);
    let key = Box::new(Ed25519MlDsa65PrivateKey::from_bytes(&seeds).unwrap());
    let public = key.public_key();
    let did = public.did().unwrap();
    let did_c = CString::new(did.as_str()).unwrap();
    let public_hex = CString::new(hex::encode(public.raw())).unwrap();
    let key_type = c"ed25519-mldsa65";
    let msg: Arc<[u8]> = Arc::from(&b"remote hybrid signing"[..]);
    let raw = DefraRemoteIdentityOptions {
        key_type: key_type.as_ptr(),
        public_key_hex: ptr::null(),
        public_key: public.raw().as_ptr(),
        public_key_len: public.raw().len(),
        signer_handle: ptr::from_ref(key.as_ref()) as usize,
        sign: Some(sign_sync),
        sign_async: None,
    };
    let hex = DefraRemoteIdentityOptions {
        public_key_hex: public_hex.as_ptr(),
        public_key: ptr::null(),
        public_key_len: 0,
        sign: None,
        sign_async: Some(sign_async),
        ..raw
    };
    for options in [raw, hex] {
        let mut result = unsafe {
            defra_identity_new_remote_sized(
                did_c.as_ptr(),
                &options,
                size_of::<DefraRemoteIdentityOptions>() as u32,
            )
        };
        assert_eq!(result.status, 0);
        let config = get_identity(&did).unwrap();
        let signer = config.remote_signer.as_ref().unwrap();
        let payloads = vec![Arc::clone(&msg), Arc::from(OVERSIZED)];
        let results = futures::executor::block_on(signer.sign_batch(payloads, None));
        let [signature, oversized] = results.as_slice() else {
            panic!("expected one result per payload");
        };
        let signature = signature.as_ref().unwrap();
        assert_eq!(signature.len(), 3373);
        assert!(public.verify(&msg, signature).unwrap());
        assert!(oversized.as_ref().unwrap_err().to_string().ends_with(
            "remote signer callback reported 3374 bytes, exceeding the 3373 byte limit"
        ));
        defra_identity_free(result.identity_ptr);
        unsafe { defra_new_identity_result_free(&mut result) };
    }

    let oversized = [0; 1985];
    let options = DefraRemoteIdentityOptions {
        public_key: oversized.as_ptr(),
        public_key_len: oversized.len(),
        ..raw
    };
    let mut result = unsafe {
        defra_identity_new_remote_sized(
            did_c.as_ptr(),
            &options,
            size_of::<DefraRemoteIdentityOptions>() as u32,
        )
    };
    assert_eq!(result.status, 1);
    assert_eq!(
        unsafe { CStr::from_ptr(result.error) }.to_str().unwrap(),
        "public_key_len 1985 exceeds maximum 1984"
    );
    unsafe { defra_new_identity_result_free(&mut result) };
}
