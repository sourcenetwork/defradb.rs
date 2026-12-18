//! The Vera worker's file keyring creates nothing until the node uses it.

use keyring::Keyring as _;
use zeroize::Zeroizing;

use super::DeferredFileKeyring;

#[test]
#[mantra_macros::req_test("defra.node_options.vera_acp.ffi_refused")]
fn the_keyring_directory_is_created_only_when_the_node_uses_it() {
    let directory = tempfile::tempdir().unwrap();
    let keys = directory.path().join("vera-worker").join("keys");
    let keyring = DeferredFileKeyring::new(keys.clone(), Zeroizing::new(b"secret".to_vec()));
    assert!(!keys.exists(), "a keyring nobody used creates nothing");

    keyring.set("worker", &[7; 32]).unwrap();
    assert!(keys.is_dir(), "the first use opens the keyring");
    assert_eq!(keyring.get("worker").unwrap().as_slice(), &[7; 32]);
    assert_eq!(keyring.list().unwrap(), vec!["worker".to_string()]);
}
