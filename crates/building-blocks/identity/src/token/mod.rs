//! JWT bearer token generation and parsing.
//!
//! This module provides functions for creating and parsing JWT bearer tokens
//! for identity authentication. Tokens are signed using the identity's private key
//! with EdDSA (Ed25519), ES256K (secp256k1), ES256 (secp256r1), ML-DSA-65, or
//! EdDSA-MLDSA65 (Ed25519 + ML-DSA-65).
//!
//! These algorithms are handled here since the jsonwebtoken crate requires
//! specific key formats (PKCS#8 DER) that differ from our crypto library's raw format.
//!
//! Checking a token a caller presents (its lifetime and audience) is
//! [`crate::auth::verify_bearer`]'s, with a clock skew tolerance of
//! [`DEFAULT_CLOCK_SKEW_SECONDS`] on either side of `nbf` and `exp`.

mod claims;
mod decoding;
mod der;
mod encoding;
mod identity;

use std::time::Duration;
use web_time::{SystemTime, UNIX_EPOCH};

use crypto::KeyType;
use serde::Serialize;

use crate::did::Did;
use crate::error::Error;
use crate::key_type::IdentityKeyType;
use crate::{FullIdentity, Result};

/// Default clock skew tolerance in seconds.
/// This allows for minor time differences between token issuer and verifier.
pub const DEFAULT_CLOCK_SKEW_SECONDS: u64 = 60;

pub use claims::IdentityClaims;
use decoding::{decode_and_verify, parse_algorithm};
use encoding::{
    encode_raw, encode_secp256k1, encode_secp256r1, BLS_AUG_V1_ALG, ED25519_ML_DSA_65_ALG,
    EDDSA_ALG, ES256K_ALG, ES256_ALG, ML_DSA_65_ALG,
};
pub use identity::TokenIdentity;

/// Generates a new JWT bearer token for the given identity.
///
/// # Parameters
/// * `identity` - The full identity (with private key) to generate the token for
/// * `duration` - How long the token should be valid
/// * `audience` - Optional audience claim for the token
/// * `authorized_account` - Optional authorized account to include in the token
///
/// # Returns
/// The JWT token as a byte vector.
///
/// # Errors
/// Returns an error if token encoding fails.
pub fn new_token<I>(
    identity: &I,
    duration: Duration,
    audience: Option<String>,
    authorized_account: Option<String>,
) -> Result<Vec<u8>>
where
    I: FullIdentity,
{
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| Error::TokenEncoding(format!("system time error: {}", e)))?;

    let exp = now + duration;
    let pub_key = identity.pub_key();
    let did = identity.did()?;
    let key_type = pub_key.key_type();

    let identity_key_type = IdentityKeyType::try_from(key_type)?;

    let claims = IdentityClaims {
        sub: pub_key.to_hex_string(),
        iss: did.to_string(),
        exp: exp.as_secs(),
        nbf: now.as_secs(),
        iat: now.as_secs(),
        aud: audience.map(|a| vec![a]),
        authorized_account,
        key_type: identity_key_type.to_string(),
    };

    let token = match key_type {
        KeyType::Ed25519 => encode_raw(EDDSA_ALG, &claims, identity)?,
        KeyType::MlDsa65 => encode_raw(ML_DSA_65_ALG, &claims, identity)?,
        KeyType::Ed25519MlDsa65 => encode_raw(ED25519_ML_DSA_65_ALG, &claims, identity)?,
        KeyType::Secp256k1 => encode_secp256k1(&claims, identity)?,
        KeyType::Secp256r1 => encode_secp256r1(&claims, identity)?,
        KeyType::Bls12381 => return Err(Error::UnsupportedKeyType(key_type)),
        _ => return Err(Error::UnsupportedKeyType(key_type)),
    };

    Ok(token.into_bytes())
}

/// Generates a new JWT bearer token with additional flattened custom claims.
///
/// This preserves DefraDB's standard identity claims and signature format while
/// allowing callers to bind request-specific authorization metadata into the JWT.
pub fn new_token_with_custom_claims<I, T>(
    identity: &I,
    duration: Duration,
    audience: Option<String>,
    authorized_account: Option<String>,
    custom_claims: T,
) -> Result<Vec<u8>>
where
    I: FullIdentity,
    T: Serialize,
{
    #[derive(Serialize)]
    struct CombinedClaims<T> {
        #[serde(flatten)]
        standard: IdentityClaims,
        #[serde(flatten)]
        custom: T,
    }

    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| Error::TokenEncoding(format!("system time error: {}", e)))?;

    let exp = now + duration;
    let pub_key = identity.pub_key();
    let did = identity.did()?;
    let key_type = pub_key.key_type();

    let identity_key_type = IdentityKeyType::try_from(key_type)?;

    let standard_claims = IdentityClaims {
        sub: pub_key.to_hex_string(),
        iss: did.to_string(),
        exp: exp.as_secs(),
        nbf: now.as_secs(),
        iat: now.as_secs(),
        aud: audience.map(|a| vec![a]),
        authorized_account,
        key_type: identity_key_type.to_string(),
    };

    let claims = CombinedClaims {
        standard: standard_claims,
        custom: custom_claims,
    };

    let token = match key_type {
        KeyType::Ed25519 => encode_raw(EDDSA_ALG, &claims, identity)?,
        KeyType::MlDsa65 => encode_raw(ML_DSA_65_ALG, &claims, identity)?,
        KeyType::Ed25519MlDsa65 => encode_raw(ED25519_ML_DSA_65_ALG, &claims, identity)?,
        KeyType::Secp256k1 => encode_secp256k1(&claims, identity)?,
        KeyType::Secp256r1 => encode_secp256r1(&claims, identity)?,
        KeyType::Bls12381 => return Err(Error::UnsupportedKeyType(key_type)),
        _ => return Err(Error::UnsupportedKeyType(key_type)),
    };

    Ok(token.into_bytes())
}

/// Signs `claims` as they are, unchecked, as a JWT of `identity`'s key: for
/// a token [`new_token`] does not mint, such as one with claims a test needs
/// missing or out of date.
pub fn sign_claims<I, T>(identity: &I, claims: &T) -> Result<Vec<u8>>
where
    I: FullIdentity,
    T: Serialize,
{
    let key_type = identity.pub_key().key_type();
    let token = match key_type {
        KeyType::Ed25519 => encode_raw(EDDSA_ALG, claims, identity)?,
        KeyType::MlDsa65 => encode_raw(ML_DSA_65_ALG, claims, identity)?,
        KeyType::Ed25519MlDsa65 => encode_raw(ED25519_ML_DSA_65_ALG, claims, identity)?,
        KeyType::Secp256k1 => encode_secp256k1(claims, identity)?,
        KeyType::Secp256r1 => encode_secp256r1(claims, identity)?,
        _ => return Err(Error::UnsupportedKeyType(key_type)),
    };
    Ok(token.into_bytes())
}

/// Extracts an identity from a JWT bearer token.
///
/// # Parameters
/// * `data` - The JWT token bytes
///
/// # Returns
/// A TokenIdentity that can be used for verification but not signing.
///
/// # Errors
/// Returns an error if:
/// * The token cannot be decoded (invalid base64 or UTF-8)
/// * The claims cannot be deserialized (malformed JSON or missing fields)
/// * The signature verification fails
/// * The header algorithm doesn't match the key_type claim
/// * The issuer claim doesn't match the DID derived from the public key
/// * The key type is unsupported
/// * The public key cannot be reconstructed from the sub claim
pub fn from_token(data: &[u8]) -> Result<TokenIdentity> {
    let token_str = std::str::from_utf8(data)
        .map_err(|e| Error::TokenDecoding(format!("invalid UTF-8: {}", e)))?;

    // ES256K isn't in jsonwebtoken's Algorithm enum, so we parse manually
    let header_alg = parse_algorithm(token_str)?;

    let verification_key_type = match header_alg.as_str() {
        EDDSA_ALG => KeyType::Ed25519,
        ML_DSA_65_ALG => KeyType::MlDsa65,
        ED25519_ML_DSA_65_ALG => KeyType::Ed25519MlDsa65,
        ES256K_ALG => KeyType::Secp256k1,
        ES256_ALG => KeyType::Secp256r1,
        BLS_AUG_V1_ALG => KeyType::Bls12381,
        alg => {
            return Err(Error::TokenDecoding(format!(
                "unsupported algorithm: {}",
                alg
            )))
        }
    };

    let (claims, public_key) = decode_and_verify(token_str, verification_key_type)?;
    let key_type: IdentityKeyType = claims.key_type.parse()?;

    let expected_alg = match key_type {
        IdentityKeyType::Ed25519 => EDDSA_ALG,
        IdentityKeyType::Secp256k1 => ES256K_ALG,
        IdentityKeyType::Secp256r1 => ES256_ALG,
        IdentityKeyType::Bls12381 => BLS_AUG_V1_ALG,
        IdentityKeyType::MlDsa65 => ML_DSA_65_ALG,
        IdentityKeyType::Ed25519MlDsa65 => ED25519_ML_DSA_65_ALG,
    };
    if header_alg != expected_alg {
        return Err(Error::TokenDecoding(format!(
            "algorithm mismatch: header specifies '{}' but key_type claim is '{}' (expected '{}')",
            header_alg, claims.key_type, expected_alg
        )));
    }

    let did_string = public_key.did().map_err(|e| Error::InvalidClaimValue {
        claim: "sub".to_string(),
        reason: format!("failed to derive DID: {}", e),
    })?;
    let did = Did::new_unchecked(did_string);

    let did_str = did.to_string();
    if claims.iss != did_str {
        return Err(Error::InvalidClaimValue {
            claim: "iss".to_string(),
            reason: format!(
                "issuer '{}' does not match DID derived from public key '{}'",
                claims.iss, did_str
            ),
        });
    }

    Ok(TokenIdentity {
        public_key,
        did,
        bearer_token: token_str.to_string(),
        authorized_account: claims.authorized_account.clone(),
        key_type,
        claims,
    })
}
