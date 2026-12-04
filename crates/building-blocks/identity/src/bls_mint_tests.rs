use super::testing::BlsKey;
use super::{
    from_token, new_token, refuse_verify_only_key, verify_auth_token, Error, Identity,
    IdentityKeyType, KeyType, RawIdentity,
};
use crypto::generate_ed25519;
use std::time::Duration;

#[test]
fn roundtrip_bls12381() {
    let key = BlsKey::from_ikm(&[42; 32]);
    let claims = key.claims(Some("roundtrip-test"));
    let expected_sub = claims.sub.clone();
    let expected_iss = claims.iss.clone();
    let token = key.sign(&claims);

    let token_identity = from_token(token.as_bytes()).unwrap();

    assert_eq!(hex::encode(token_identity.pub_key().raw()), expected_sub);
    assert_eq!(token_identity.did().unwrap().to_string(), expected_iss);
    assert_eq!(token_identity.key_type(), IdentityKeyType::Bls12381);
    assert!(verify_auth_token(&token_identity, "roundtrip-test").is_ok());
}

#[test]
fn tampered_signature_rejected_bls12381() {
    let key = BlsKey::from_ikm(&[42; 32]);
    let token = key.sign(&key.claims(None));
    let result = from_token(super::testing::tamper(&token).as_bytes());
    assert!(matches!(result.unwrap_err(), Error::TokenDecoding(_)));
}

#[test]
fn bls12381_wrong_signer_rejected() {
    let owner = BlsKey::from_ikm(&[42; 32]);
    let other = BlsKey::from_ikm(&[7; 32]);
    let token = other.sign(&owner.claims(None));
    assert!(from_token(token.as_bytes()).is_err());
}

#[test]
fn bls12381_is_refused_outside_http() {
    let key = BlsKey::from_ikm(&[42; 32]);
    let token = key.sign(&key.claims(None));
    let identity = from_token(token.as_bytes()).unwrap();

    assert!(matches!(
        refuse_verify_only_key(&identity).unwrap_err(),
        Error::UnsupportedKeyType(KeyType::Bls12381)
    ));

    let signing = RawIdentity::from_private_key(generate_ed25519().unwrap()).unwrap();
    let accepted =
        from_token(&new_token(&signing, Duration::from_secs(60), None, None).unwrap()).unwrap();
    assert!(refuse_verify_only_key(&accepted).is_ok());
}
