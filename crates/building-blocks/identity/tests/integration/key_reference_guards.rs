//! Each guard on a key-reference token, refused by a token that breaks only it.

use std::time::Duration;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use crypto::KeyType;
use identity::{
    auth::{verify_bearer, Rejection},
    from_token_with_resolver, key_reference, new_token, Error, FullIdentity, Identity,
    IdentityKeyType, KeyResolver, RawIdentity, ResolvedKey,
};
use serde_json::{json, Value};

struct FixedResolver(Option<ResolvedKey>);

impl KeyResolver for FixedResolver {
    fn resolve(&self, _reference: &str) -> Option<ResolvedKey> {
        self.0.clone()
    }
}

fn ml_dsa(seed: u8) -> RawIdentity {
    RawIdentity::from_bytes(KeyType::MlDsa65, &[seed; 32]).unwrap()
}

fn resolved(identity: &RawIdentity, key_type: IdentityKeyType) -> FixedResolver {
    FixedResolver(Some(ResolvedKey {
        key_type,
        public_key: identity.pub_key().raw_owned(),
    }))
}

fn parts(token: &[u8]) -> (Value, Value) {
    let token = std::str::from_utf8(token).unwrap();
    let mut parts = token.split('.');
    let mut decode =
        || serde_json::from_slice(&URL_SAFE_NO_PAD.decode(parts.next().unwrap()).unwrap()).unwrap();
    (decode(), decode())
}

fn signed<I>(identity: &I, header: &Value, claims: &Value) -> String
where
    I: FullIdentity,
{
    let input = format!(
        "{}.{}",
        URL_SAFE_NO_PAD.encode(header.to_string()),
        URL_SAFE_NO_PAD.encode(claims.to_string())
    );
    let signature = identity.sign(input.as_bytes()).unwrap();
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(signature))
}

fn compact(identity: &RawIdentity) -> (Value, Value) {
    parts(
        &new_token(
            identity,
            Duration::from_secs(3600),
            Some("guard.test".into()),
            None,
        )
        .unwrap(),
    )
}

fn refused<R>(token: &str, resolver: &R) -> Error
where
    R: KeyResolver,
{
    from_token_with_resolver(token.as_bytes(), resolver).unwrap_err()
}

#[test]
fn unsupported_versions_are_refused() {
    let identity = ml_dsa(50);
    let (mut header, claims) = compact(&identity);
    for version in [1, 3] {
        header["ver"] = json!(version);
        let token = signed(&identity, &header, &claims);
        let error = refused(&token, &resolved(&identity, IdentityKeyType::MlDsa65));
        assert!(
            matches!(&error, Error::TokenDecoding(message) if message == &format!("unsupported token format version: {version}")),
            "ver {version}: {error:?}"
        );
    }
}

#[test]
fn key_reference_is_only_for_ml_dsa() {
    let identity = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let (header, mut claims) =
        parts(&new_token(&identity, Duration::from_secs(3600), None, None).unwrap());
    let reference = key_reference(IdentityKeyType::Ed25519, identity.pub_key().raw());
    let mut header = header;
    header["ver"] = json!(2);
    header["kid"] = json!(reference);
    claims.as_object_mut().unwrap().remove("sub");
    claims.as_object_mut().unwrap().remove("iss");
    let token = signed(&identity, &header, &claims);
    let error = refused(&token, &resolved(&identity, IdentityKeyType::Ed25519));
    assert!(
        matches!(&error, Error::InvalidClaimValue { claim, .. } if claim == "key_type"),
        "{error:?}"
    );
}

#[test]
fn key_reference_token_carries_no_subject_or_issuer() {
    let identity = ml_dsa(51);
    for claim in ["sub", "iss"] {
        let (header, mut claims) = compact(&identity);
        claims[claim] = json!(identity.pub_key().to_hex_string());
        let token = signed(&identity, &header, &claims);
        let error = refused(&token, &resolved(&identity, IdentityKeyType::MlDsa65));
        assert!(
            matches!(&error, Error::InvalidClaimValue { reason, .. } if reason.contains("omit sub and iss")),
            "{claim}: {error:?}"
        );
    }
}

#[test]
fn key_reference_needs_a_well_formed_kid() {
    let identity = ml_dsa(52);
    let cases: [(Option<Value>, &str); 4] = [
        (None, "missing its kid"),
        (Some(json!("sha256:short")), "invalid key reference"),
        (
            Some(json!(format!("sha512:{}", "A".repeat(43)))),
            "invalid key reference",
        ),
        (Some(json!(5)), "invalid kid header"),
    ];
    for (kid, expected) in cases {
        let (mut header, claims) = compact(&identity);
        match &kid {
            Some(kid) => header["kid"] = kid.clone(),
            None => {
                header.as_object_mut().unwrap().remove("kid");
            }
        }
        let token = signed(&identity, &header, &claims);
        let error = refused(&token, &resolved(&identity, IdentityKeyType::MlDsa65));
        assert!(
            matches!(&error, Error::TokenDecoding(message) if message.contains(expected)),
            "kid {kid:?}: {error:?}"
        );
        assert!(
            matches!(
                verify_bearer(&token, &["guard.test"]),
                Err(Error::Rejected(Rejection::InvalidToken))
            ),
            "kid {kid:?} must be an invalid auth token"
        );
    }
}

#[test]
fn malformed_version_is_an_invalid_auth_token() {
    let identity = ml_dsa(53);
    let (mut header, claims) = compact(&identity);
    header["ver"] = json!("2");
    let token = signed(&identity, &header, &claims);
    assert!(matches!(
        verify_bearer(&token, &["guard.test"]),
        Err(Error::Rejected(Rejection::InvalidToken))
    ));
}

#[test]
fn resolved_key_type_must_match_the_claim() {
    let identity = ml_dsa(54);
    let (header, claims) = compact(&identity);
    let token = signed(&identity, &header, &claims);
    let error = refused(&token, &resolved(&identity, IdentityKeyType::Ed25519));
    assert!(
        matches!(&error, Error::InvalidClaimValue { claim, .. } if claim == "kid"),
        "{error:?}"
    );
}

#[test]
fn resolved_key_must_hash_back_to_the_kid() {
    let identity = ml_dsa(55);
    let (header, claims) = compact(&identity);
    let token = signed(&identity, &header, &claims);
    let error = refused(&token, &resolved(&ml_dsa(56), IdentityKeyType::MlDsa65));
    assert!(
        matches!(&error, Error::TokenDecoding(message) if message.contains("does not match key reference")),
        "{error:?}"
    );
}
