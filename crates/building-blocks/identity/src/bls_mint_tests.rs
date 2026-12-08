use super::testing::BlsKey;
use super::{
    auth::{verify_bearer, verify_bearer_signing_key_only, Rejection},
    from_token, new_token, Error, Identity, IdentityKeyType, RawIdentity,
};
use crypto::keys::PrivateKey;
use crypto::{generate_ed25519, generate_secp256k1, generate_secp256r1};
use std::time::Duration;

fn signing_key_is_accepted<P>(private_key: P, key_type: IdentityKeyType)
where
    P: PrivateKey + 'static,
{
    let signing = RawIdentity::from_private_key(private_key).unwrap();
    let token = new_token(
        &signing,
        Duration::from_secs(60),
        Some("roundtrip-test".to_owned()),
        None,
    )
    .unwrap();
    assert_eq!(from_token(&token).unwrap().key_type(), key_type);
    let token = String::from_utf8(token).unwrap();
    assert!(verify_bearer_signing_key_only(&token, &["roundtrip-test"]).is_ok());
}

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
    assert!(verify_bearer(&token, &["roundtrip-test"]).is_ok());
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
    let token = key.token("roundtrip-test");

    assert!(matches!(
        verify_bearer_signing_key_only(&token, &["roundtrip-test"]).unwrap_err(),
        crate::Error::Rejected(Rejection::UnsupportedKeyType(crypto::KeyType::Bls12381))
    ));

    signing_key_is_accepted(generate_ed25519().unwrap(), IdentityKeyType::Ed25519);
    signing_key_is_accepted(generate_secp256k1().unwrap(), IdentityKeyType::Secp256k1);
    signing_key_is_accepted(generate_secp256r1().unwrap(), IdentityKeyType::Secp256r1);
}
