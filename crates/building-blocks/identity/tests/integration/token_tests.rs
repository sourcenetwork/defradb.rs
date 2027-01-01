//! Integration tests for JWT token operations.
//!
//! Tests for JWT token creation, verification, and security properties
//! including signature validation and tamper detection.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use crypto::{generate_ed25519, generate_secp256k1, generate_secp256r1, KeyType};
use identity::{
    auth::{verify_bearer, Rejection},
    from_token, from_token_with_resolver, key_reference, new_token, new_token_with_format, Error,
    Identity, IdentityKeyType, KeyResolver, RawIdentity, ResolvedKey, TokenFormat,
};

struct SingleKeyResolver {
    reference: String,
    key: ResolvedKey,
}

impl KeyResolver for SingleKeyResolver {
    fn resolve(&self, reference: &str) -> Option<ResolvedKey> {
        (self.reference == reference).then(|| self.key.clone())
    }
}

#[test]
fn test_new_token_ed25519() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        Some("account123".to_string()),
    )
    .unwrap();

    assert!(!token.is_empty());
    let token_str = std::str::from_utf8(&token).unwrap();
    assert!(token_str.contains('.'));
}

#[test]
fn test_new_token_secp256k1() {
    let private_key = generate_secp256k1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        None,
    )
    .unwrap();

    assert!(!token.is_empty());
    let token_str = std::str::from_utf8(&token).unwrap();
    assert!(token_str.contains('.'));
}

#[test]
fn test_new_token_secp256r1() {
    let private_key = generate_secp256r1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        None,
    )
    .unwrap();

    assert!(!token.is_empty());
    let token_str = std::str::from_utf8(&token).unwrap();
    assert!(token_str.contains('.'));
}

#[test]
fn test_from_token_secp256r1() {
    let private_key = generate_secp256r1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_did = identity.did().unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        Some("browser-account".to_string()),
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.did().unwrap(), original_did);
    assert_eq!(token_identity.key_type(), IdentityKeyType::Secp256r1);
    assert_eq!(token_identity.authorized_account(), Some("browser-account"));
}

#[test]
fn test_roundtrip_secp256r1() {
    let private_key = generate_secp256r1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_pub_key = identity.pub_key().raw();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("roundtrip-test".to_string()),
        None,
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.pub_key().raw(), original_pub_key);
    let caller = verify_bearer(std::str::from_utf8(&token).unwrap(), &["roundtrip-test"]).unwrap();
    assert_eq!(caller.did, identity.did().unwrap());
}

#[test]
fn test_tampered_signature_rejected_secp256r1() {
    let private_key = generate_secp256r1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let mut tampered_sig = sig_bytes.clone();
    tampered_sig[0] ^= 0xFF;
    tampered_sig[10] ^= 0xFF;
    let tampered_sig_b64 = URL_SAFE_NO_PAD.encode(&tampered_sig);
    let tampered_token = format!("{}.{}.{}", parts[0], parts[1], tampered_sig_b64);

    let result = from_token(tampered_token.as_bytes());
    assert!(result.is_err());
}

#[test]
fn test_from_token_ed25519() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_did = identity.did().unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        Some("account123".to_string()),
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.did().unwrap(), original_did);
    assert_eq!(token_identity.key_type(), IdentityKeyType::Ed25519);
    assert_eq!(token_identity.authorized_account(), Some("account123"));
}

#[test]
fn test_from_token_secp256k1() {
    let private_key = generate_secp256k1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_did = identity.did().unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-audience".to_string()),
        None,
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.did().unwrap(), original_did);
    assert_eq!(token_identity.key_type(), IdentityKeyType::Secp256k1);
    assert_eq!(token_identity.authorized_account(), None);
}

#[test]
fn test_roundtrip_ed25519() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_pub_key = identity.pub_key().raw();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("roundtrip-test".to_string()),
        Some("test-account".to_string()),
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.pub_key().raw(), original_pub_key);
    let caller = verify_bearer(std::str::from_utf8(&token).unwrap(), &["roundtrip-test"]).unwrap();
    assert_eq!(caller.did, identity.did().unwrap());
    assert_eq!(token_identity.authorized_account(), Some("test-account"));
}

#[test]
fn test_roundtrip_secp256k1() {
    let private_key = generate_secp256k1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let original_pub_key = identity.pub_key().raw();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("roundtrip-test".to_string()),
        None,
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.pub_key().raw(), original_pub_key);
    let caller = verify_bearer(std::str::from_utf8(&token).unwrap(), &["roundtrip-test"]).unwrap();
    assert_eq!(caller.did, identity.did().unwrap());
}

#[test]
fn hybrid_roundtrip_requires_both_signature_halves() {
    let mut seeds = [0u8; 64];
    seeds[..32].fill(31);
    seeds[32..].fill(47);
    let identity = RawIdentity::from_bytes(KeyType::Ed25519MlDsa65, &seeds).unwrap();
    let original_did = identity.did().unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("roundtrip-test".to_string()),
        None,
    )
    .unwrap();
    let token_identity = from_token(&token).unwrap();

    assert_eq!(token_identity.did().unwrap(), original_did);
    assert_eq!(token_identity.key_type(), IdentityKeyType::Ed25519MlDsa65);
    assert_eq!(token_identity.claims().key_type, "ed25519-mldsa65");
    let caller = verify_bearer(std::str::from_utf8(&token).unwrap(), &["roundtrip-test"]).unwrap();
    assert_eq!(caller.did, original_did);

    let token_str = String::from_utf8(token).unwrap();
    let (input, signature) = token_str.rsplit_once('.').unwrap();
    let signature = URL_SAFE_NO_PAD.decode(signature).unwrap();
    assert_eq!(signature.len(), 64 + 3309);
    for at in [0, 64] {
        let mut tampered = signature.clone();
        tampered[at] ^= 0xff;
        let token = format!("{input}.{}", URL_SAFE_NO_PAD.encode(tampered));
        assert!(
            from_token(token.as_bytes()).is_err(),
            "byte {at} was accepted"
        );
    }
}

#[test]
fn test_invalid_token_format() {
    let result = from_token(b"not-a-valid-jwt");
    assert!(result.is_err());
}

#[test]
fn test_token_claims_content() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();
    let expected_did = identity.did().unwrap();
    let expected_pub_key_hex = identity.pub_key().to_hex_string();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("test-aud".to_string()),
        Some("my-account".to_string()),
    )
    .unwrap();

    let token_identity = from_token(&token).unwrap();
    let claims = token_identity.claims();

    assert_eq!(claims.sub, expected_pub_key_hex);
    assert_eq!(claims.iss, expected_did.to_string());
    assert_eq!(claims.aud, Some(vec!["test-aud".to_string()]));
    assert_eq!(claims.authorized_account, Some("my-account".to_string()));
    assert_eq!(claims.key_type, "ed25519");
    assert!(claims.exp > claims.iat);
    assert_eq!(claims.nbf, claims.iat);
}

#[test]
fn test_token_identity_debug() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();

    let token_identity = from_token(&token).unwrap();
    let debug_str = format!("{:?}", token_identity);

    assert!(debug_str.contains("TokenIdentity"));
    assert!(debug_str.contains("did:key:"));
    assert!(debug_str.contains("Ed25519"));
}

// Security tests

#[test]
fn test_tampered_signature_rejected_ed25519() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let mut tampered_sig = sig_bytes.clone();
    tampered_sig[0] ^= 0xFF;
    tampered_sig[10] ^= 0xFF;
    let tampered_sig_b64 = URL_SAFE_NO_PAD.encode(&tampered_sig);
    let tampered_token = format!("{}.{}.{}", parts[0], parts[1], tampered_sig_b64);

    let result = from_token(tampered_token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, Error::TokenDecoding(ref msg) if msg.contains("signature verification failed")),
        "Expected signature verification failure, got: {:?}",
        err
    );
}

#[test]
fn test_tampered_signature_rejected_secp256k1() {
    let private_key = generate_secp256k1().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let sig_bytes = URL_SAFE_NO_PAD.decode(parts[2]).unwrap();
    let mut tampered_sig = sig_bytes.clone();
    tampered_sig[0] ^= 0xFF;
    tampered_sig[10] ^= 0xFF;
    let tampered_sig_b64 = URL_SAFE_NO_PAD.encode(&tampered_sig);
    let tampered_token = format!("{}.{}.{}", parts[0], parts[1], tampered_sig_b64);

    let result = from_token(tampered_token.as_bytes());
    assert!(result.is_err());
}

#[test]
fn test_tampered_payload_rejected() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("original-audience".to_string()),
        None,
    )
    .unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).unwrap();
    let mut claims: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();
    claims["aud"] = serde_json::json!(["tampered-audience"]);
    let tampered_payload = URL_SAFE_NO_PAD.encode(serde_json::to_string(&claims).unwrap());
    let tampered_token = format!("{}.{}.{}", parts[0], tampered_payload, parts[2]);

    let result = from_token(tampered_token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, Error::TokenDecoding(ref msg) if msg.contains("signature verification failed")),
        "Expected signature verification failure, got: {:?}",
        err
    );
}

#[test]
fn test_wrong_signer_rejected() {
    let attacker_key = generate_ed25519().unwrap();
    let attacker_identity = RawIdentity::from_private_key(attacker_key).unwrap();

    let victim_key = generate_ed25519().unwrap();
    let victim_identity = RawIdentity::from_private_key(victim_key).unwrap();

    let attacker_token =
        new_token(&attacker_identity, Duration::from_secs(3600), None, None).unwrap();
    let attacker_token_str = String::from_utf8(attacker_token).unwrap();
    let parts: Vec<&str> = attacker_token_str.split('.').collect();

    let victim_pub_key_hex = victim_identity.pub_key().to_hex_string();
    let victim_did = victim_identity.did().unwrap();

    let fake_claims = serde_json::json!({
        "sub": victim_pub_key_hex,
        "iss": victim_did.to_string(),
        "exp": 9999999999u64,
        "nbf": 0,
        "iat": 0,
        "key_type": "ed25519",
    });
    let fake_payload = URL_SAFE_NO_PAD.encode(serde_json::to_string(&fake_claims).unwrap());
    let forged_token = format!("{}.{}.{}", parts[0], fake_payload, parts[2]);

    let result = from_token(forged_token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(
        matches!(err, Error::TokenDecoding(ref msg) if msg.contains("signature verification failed")),
        "Expected signature verification failure, got: {:?}",
        err
    );
}

#[test]
fn test_algorithm_mismatch_rejected() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).unwrap();
    let mut claims: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();
    // Change key_type to secp256k1 while header says EdDSA
    claims["key_type"] = serde_json::json!("secp256k1");
    let modified_payload = URL_SAFE_NO_PAD.encode(serde_json::to_string(&claims).unwrap());
    let modified_token = format!("{}.{}.{}", parts[0], modified_payload, parts[2]);

    let result = from_token(modified_token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    // Should fail at signature verification (before algorithm check) or algorithm mismatch
    assert!(
        matches!(err, Error::TokenDecoding(ref msg) if msg.contains("signature") || msg.contains("algorithm mismatch")),
        "Expected signature or algorithm error, got: {:?}",
        err
    );
}

#[test]
fn test_issuer_mismatch_rejected() {
    let private_key = generate_ed25519().unwrap();
    let identity = RawIdentity::from_private_key(private_key).unwrap();

    // Create another identity to get a different DID
    let other_key = generate_ed25519().unwrap();
    let other_identity = RawIdentity::from_private_key(other_key).unwrap();
    let other_did = other_identity.did().unwrap();

    let token = new_token(&identity, Duration::from_secs(3600), None, None).unwrap();
    let token_str = String::from_utf8(token).unwrap();

    let parts: Vec<&str> = token_str.split('.').collect();
    let payload_bytes = URL_SAFE_NO_PAD.decode(parts[1]).unwrap();
    let mut claims: serde_json::Value = serde_json::from_slice(&payload_bytes).unwrap();
    // Change iss to a different DID
    claims["iss"] = serde_json::json!(other_did.to_string());
    let modified_payload = URL_SAFE_NO_PAD.encode(serde_json::to_string(&claims).unwrap());
    let modified_token = format!("{}.{}.{}", parts[0], modified_payload, parts[2]);

    let result = from_token(modified_token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    // Should fail at signature verification (payload was modified)
    assert!(
        matches!(err, Error::TokenDecoding(ref msg) if msg.contains("signature")),
        "Expected signature error, got: {:?}",
        err
    );
}

#[test]
fn test_unsupported_algorithm() {
    let header = serde_json::json!({
        "alg": "RS256",
        "typ": "JWT"
    });
    let header_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());
    let payload_b64 = URL_SAFE_NO_PAD.encode(b"{}");
    let sig_b64 = URL_SAFE_NO_PAD.encode([0u8; 64]);
    let token = format!("{}.{}.{}", header_b64, payload_b64, sig_b64);

    let result = from_token(token.as_bytes());
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, Error::TokenDecoding(ref msg) if msg.contains("unsupported algorithm")));
}

#[test]
fn test_invalid_utf8_token() {
    let result = from_token(&[0xFF, 0xFE, 0x00, 0x01]);
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, Error::TokenDecoding(ref msg) if msg.contains("invalid UTF-8")));
}

#[test]
fn test_invalid_base64_header() {
    let result = from_token(b"!!!invalid-base64!!!.payload.signature");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(matches!(err, Error::TokenDecoding(ref msg) if msg.contains("base64")));
}

#[test]
fn ml_dsa_key_reference_token_fits_proxy_headers_and_resolves() {
    let identity = RawIdentity::from_bytes(KeyType::MlDsa65, &[43; 32]).unwrap();
    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("example.test:9181".to_string()),
        None,
    )
    .unwrap();
    assert!(
        token.len() + "Bearer ".len() <= 5 * 1024,
        "ML-DSA-65 bearer header is {} bytes",
        token.len() + "Bearer ".len()
    );

    let parts: Vec<&str> = std::str::from_utf8(&token).unwrap().split('.').collect();
    let header: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    let claims: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[1]).unwrap()).unwrap();
    assert_eq!(header["ver"], 2);
    assert!(header["kid"].as_str().is_some());
    assert!(claims.get("sub").is_none());
    assert!(claims.get("iss").is_none());

    let reference = key_reference(IdentityKeyType::MlDsa65, identity.pub_key().raw());
    assert_eq!(header["kid"], reference);
    let resolver = SingleKeyResolver {
        reference,
        key: ResolvedKey {
            key_type: IdentityKeyType::MlDsa65,
            public_key: identity.pub_key().raw_owned(),
        },
    };
    let token_identity = from_token_with_resolver(&token, &resolver).unwrap();
    assert_eq!(token_identity.did().unwrap(), identity.did().unwrap());
    assert_eq!(token_identity.key_type(), IdentityKeyType::MlDsa65);
    assert_eq!(token_identity.pub_key().raw(), identity.pub_key().raw());
    assert!(matches!(
        verify_bearer(std::str::from_utf8(&token).unwrap(), &["example.test:9181"]),
        Err(Error::Rejected(Rejection::InvalidToken))
    ));
}

#[test]
fn ml_dsa_legacy_full_key_token_still_authenticates() {
    let identity = RawIdentity::from_bytes(KeyType::MlDsa65, &[44; 32]).unwrap();
    let token = new_token_with_format(
        &identity,
        Duration::from_secs(3600),
        Some("legacy.test".to_string()),
        None,
        TokenFormat::FullKey,
    )
    .unwrap();
    let token_identity = from_token(&token).unwrap();
    assert_eq!(token_identity.did().unwrap(), identity.did().unwrap());
    assert_eq!(
        token_identity.claims().sub,
        identity.pub_key().to_hex_string()
    );
    assert_eq!(
        token_identity.claims().iss,
        identity.did().unwrap().to_string()
    );
    assert!(verify_bearer(std::str::from_utf8(&token).unwrap(), &["legacy.test"]).is_ok());
}

#[test]
fn unknown_ml_dsa_key_reference_is_invalid_auth_token() {
    let identity = RawIdentity::from_bytes(KeyType::MlDsa65, &[45; 32]).unwrap();
    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("unknown.test".to_string()),
        None,
    )
    .unwrap();
    let token = String::from_utf8(token).unwrap();
    let parts: Vec<&str> = token.split('.').collect();
    let mut header: serde_json::Value =
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts[0]).unwrap()).unwrap();
    header["kid"] = serde_json::json!(format!("sha256:{}", "A".repeat(43)));
    let modified_header = URL_SAFE_NO_PAD.encode(serde_json::to_string(&header).unwrap());
    let modified = format!("{modified_header}.{}.{}", parts[1], parts[2]);

    assert!(matches!(
        from_token(modified.as_bytes()),
        Err(Error::TokenDecoding(message)) if message.contains("unknown key reference")
    ));
    assert!(matches!(
        verify_bearer(&modified, &["unknown.test"]),
        Err(Error::Rejected(Rejection::InvalidToken))
    ));
}

#[test]
fn configured_identity_resolves_ml_dsa_key_reference() {
    use defra_core::signing::{IdentityHold, SigningConfig, SigningKeyType};

    let identity = RawIdentity::from_bytes(KeyType::MlDsa65, &[46; 32]).unwrap();
    let did = identity.did().unwrap();
    let hold = IdentityHold::new(
        did.as_str(),
        SigningConfig {
            key_type: SigningKeyType::MlDsa65,
            private_key_bytes: identity.private_key_bytes(),
            public_key_bytes: identity.public_key_bytes(),
            public_key_hex: identity.pub_key().to_hex_string(),
            remote_signer: None,
            signing_authorization: None,
        },
    )
    .unwrap();
    let token = new_token(
        &identity,
        Duration::from_secs(3600),
        Some("configured.test".to_string()),
        None,
    )
    .unwrap();
    assert_eq!(from_token(&token).unwrap().did().unwrap(), did);
    drop(hold);
    assert!(matches!(
        verify_bearer(std::str::from_utf8(&token).unwrap(), &["configured.test"]),
        Err(Error::Rejected(Rejection::InvalidToken))
    ));
}
