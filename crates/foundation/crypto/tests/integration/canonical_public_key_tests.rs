//! A public key's one spelling: the lowercase hex of its raw bytes, and one
//! `raw` for each key.

use crypto::{
    generate_ed25519, generate_key, public_key_from_bytes, public_key_from_canonical_hex, KeyType,
    PrivateKey, Secp256k1PublicKey, Secp256r1PublicKey,
};

/// The lowercase hex of a fresh public key of `key_type`, one that holds a
/// letter, so that capitals differ from lowercase.
fn lettered(key_type: KeyType) -> String {
    std::iter::repeat_with(|| {
        hex::encode(
            generate_key(key_type)
                .map(|key| key.public_key().raw().to_vec())
                .expect("a key of this type is generated"),
        )
    })
    .find(|hex| hex.bytes().any(|byte| byte.is_ascii_lowercase()))
    .unwrap()
}

/// A BLS12-381 public key, compressed (48 bytes) and uncompressed (96 bytes).
#[cfg(not(target_arch = "wasm32"))]
fn bls_key() -> (Vec<u8>, Vec<u8>) {
    let key = blst::min_pk::SecretKey::key_gen(&[7u8; 32], &[])
        .unwrap()
        .sk_to_pk();
    (key.to_bytes().to_vec(), key.serialize().to_vec())
}

/// Checks `lowercase` is taken as its key's spelling, and no other casing is.
fn check_only_lowercase_is_taken(key_type: KeyType, lowercase: &str) {
    let key = public_key_from_canonical_hex(key_type, lowercase)
        .unwrap_or_else(|| panic!("{key_type:?}: the lowercase hex is the key"));
    assert_eq!(hex::encode(key.raw()), lowercase, "{key_type:?}");
    assert!(
        public_key_from_canonical_hex(key_type, &lowercase.to_uppercase()).is_none(),
        "{key_type:?}"
    );
    let at = lowercase.find(|c: char| c.is_ascii_lowercase()).unwrap();
    let mut mixed = lowercase.to_owned();
    mixed.replace_range(at..=at, &lowercase[at..=at].to_uppercase());
    assert!(
        public_key_from_canonical_hex(key_type, &mixed).is_none(),
        "{key_type:?}"
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn only_the_lowercase_hex_of_a_keys_raw_bytes_is_taken() {
    for key_type in [
        KeyType::Ed25519,
        KeyType::Secp256k1,
        KeyType::Secp256r1,
        KeyType::MlDsa65,
    ] {
        check_only_lowercase_is_taken(key_type, &lettered(key_type));
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn a_bls_key_has_one_spelling_its_compressed_one() {
    let (compressed, uncompressed) = bls_key();
    assert_eq!((compressed.len(), uncompressed.len()), (48, 96));
    let lowercase = hex::encode(&compressed);
    check_only_lowercase_is_taken(KeyType::Bls12381, &lowercase);
    // The uncompressed point is the same key: parsed, it is kept compressed, so
    // its DID and its spelling are the compressed key's. As text it is not.
    let parsed = public_key_from_bytes(KeyType::Bls12381, &uncompressed).unwrap();
    assert_eq!(parsed.raw(), compressed.as_slice());
    assert_eq!(
        parsed.did().unwrap(),
        public_key_from_bytes(KeyType::Bls12381, &compressed)
            .unwrap()
            .did()
            .unwrap()
    );
    assert!(
        public_key_from_canonical_hex(KeyType::Bls12381, &hex::encode(&uncompressed)).is_none()
    );
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn an_uncompressed_point_is_not_the_spelling_of_a_compressed_key() {
    let k1 = crypto::generate_secp256k1().unwrap();
    let r1 = crypto::generate_secp256r1().unwrap();
    let k1_uncompressed = hex::encode(
        Secp256k1PublicKey::from_bytes(k1.public_key().raw())
            .unwrap()
            .underlying()
            .to_sec1_point(false)
            .as_bytes(),
    );
    let r1_uncompressed = hex::encode(
        Secp256r1PublicKey::from_bytes(r1.public_key().raw())
            .unwrap()
            .underlying()
            .to_sec1_point(false)
            .as_bytes(),
    );
    for (key_type, raw, uncompressed) in [
        (KeyType::Secp256k1, k1.public_key().raw(), k1_uncompressed),
        (KeyType::Secp256r1, r1.public_key().raw(), r1_uncompressed),
    ] {
        assert_eq!(uncompressed.len(), 130, "{key_type:?}");
        assert!(public_key_from_canonical_hex(key_type, &hex::encode(raw)).is_some());
        assert!(public_key_from_canonical_hex(key_type, &uncompressed).is_none());
        // Parsed as bytes, the same point is the same key.
        let parsed = public_key_from_bytes(key_type, &hex::decode(&uncompressed).unwrap()).unwrap();
        assert_eq!(parsed.raw(), raw, "{key_type:?}");
    }
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn an_ed25519_key_is_only_the_encoding_its_point_compresses_to() {
    // y = 2^255 - 16 is y = 3 written with a coordinate that is not below the
    // field's prime: a point of large order, in a second encoding.
    let mut non_canonical = [0xffu8; 32];
    non_canonical[0] = 0xf0;
    non_canonical[31] = 0x7f;
    let error = public_key_from_bytes(KeyType::Ed25519, &non_canonical)
        .err()
        .unwrap();
    assert!(
        error
            .to_string()
            .ends_with("not the canonical encoding of its point"),
        "{error}"
    );
    let ordinary = generate_ed25519().unwrap();
    assert!(public_key_from_bytes(KeyType::Ed25519, ordinary.public_key().raw()).is_ok());
    // A small-order point's own encoding is canonical, and is refused as a small-order key.
    let mut small_order = [0u8; 32];
    small_order[0] = 1;
    let error = public_key_from_bytes(KeyType::Ed25519, &small_order)
        .err()
        .unwrap();
    assert!(matches!(error, crypto::Error::InvalidEd25519PublicKey));
}

#[test]
#[mantra_macros::req_test("defra.signature.client_session.key_spelling")]
fn text_that_is_not_a_key_in_hex_is_not_taken() {
    let lowercase = hex::encode(generate_ed25519().unwrap().public_key().raw());
    assert!(public_key_from_canonical_hex(KeyType::Ed25519, "").is_none());
    assert!(public_key_from_canonical_hex(KeyType::Ed25519, "not hex").is_none());
    assert!(public_key_from_canonical_hex(KeyType::Ed25519, &lowercase[..62]).is_none());
    assert!(public_key_from_canonical_hex(KeyType::Ed25519, &format!("{lowercase}00")).is_none());
}
