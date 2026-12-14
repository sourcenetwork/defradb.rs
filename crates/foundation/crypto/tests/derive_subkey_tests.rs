//! HKDF subkey derivation.

use crypto::derive_subkey;

#[test]
fn different_info_gives_different_keys() {
    let key = [7u8; 32];
    let a = derive_subkey(&key, b"signing").unwrap();
    let b = derive_subkey(&key, b"encryption").unwrap();
    assert_ne!(a, b);
}

#[test]
fn same_inputs_give_the_same_key() {
    let key = [7u8; 32];
    assert_eq!(
        derive_subkey(&key, b"signing").unwrap(),
        derive_subkey(&key, b"signing").unwrap()
    );
}

#[test]
fn the_subkey_differs_from_its_parent_and_follows_it() {
    let key = [7u8; 32];
    let sub = derive_subkey(&key, b"signing").unwrap();
    assert_ne!(sub, key);
    assert_ne!(sub, derive_subkey(&[8u8; 32], b"signing").unwrap());
}
