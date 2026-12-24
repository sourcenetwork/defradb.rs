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
use crate::key_resolver::{is_key_reference, key_reference};
use crate::key_type::IdentityKeyType;
use crate::{ConfiguredKeys, KeyResolver, Result, SigningIdentity};

/// Default clock skew tolerance in seconds.
/// This allows for minor time differences between token issuer and verifier.
pub const DEFAULT_CLOCK_SKEW_SECONDS: u64 = 60;

pub use claims::IdentityClaims;
use decoding::{
    decode_claims, decode_public_key, decode_public_key_from_claims, parse_header,
    verify_with_public_key,
};
use encoding::{
    encode_raw, encode_raw_key_reference, encode_secp256k1, encode_secp256r1, BLS_AUG_V1_ALG,
    ED25519_ML_DSA_65_ALG, EDDSA_ALG, ES256K_ALG, ES256_ALG, ML_DSA_65_ALG,
};
pub use identity::TokenIdentity;

const KEY_REFERENCE_VERSION: u64 = 2;

pub(crate) fn uses_key_reference(token: &str) -> bool {
    decoding::header_names_key_reference(token)
}

/// The representation a bearer token uses for its signing key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum TokenFormat {
    /// An ML-DSA-65 token names its key with a compact protected `kid`; other
    /// key types keep their self-contained representation.
    #[default]
    KeyReference,
    /// Every key type carries its public key in `sub` and its DID in `iss`.
    FullKey,
}

/// Generates a new JWT bearer token for the given identity.
///
/// # Parameters
/// * `identity` - The signing identity to generate the token for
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
    I: SigningIdentity + ?Sized,
{
    new_token_with_format(
        identity,
        duration,
        audience,
        authorized_account,
        TokenFormat::KeyReference,
    )
}

/// Generates a new JWT bearer token in the requested key representation.
pub fn new_token_with_format<I>(
    identity: &I,
    duration: Duration,
    audience: Option<String>,
    authorized_account: Option<String>,
    format: TokenFormat,
) -> Result<Vec<u8>>
where
    I: SigningIdentity + ?Sized,
{
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| Error::TokenEncoding(format!("system time error: {}", e)))?;

    let pub_key = identity.pub_key();
    let key_type = pub_key.key_type();
    let identity_key_type = IdentityKeyType::try_from(key_type)?;
    let compact = compact_ml_dsa(format, key_type);
    let claims = IdentityClaims {
        sub: if compact {
            String::new()
        } else {
            pub_key.to_hex_string()
        },
        iss: if compact {
            String::new()
        } else {
            identity.did()?.to_string()
        },
        exp: (now + duration).as_secs(),
        nbf: now.as_secs(),
        iat: now.as_secs(),
        aud: audience.map(|a| vec![a]),
        authorized_account,
        key_type: identity_key_type.to_string(),
    };
    encode_token(identity, &claims, format)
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
    I: SigningIdentity + ?Sized,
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

    let pub_key = identity.pub_key();
    let key_type = pub_key.key_type();
    let identity_key_type = IdentityKeyType::try_from(key_type)?;
    let format = TokenFormat::KeyReference;
    let compact = compact_ml_dsa(format, key_type);
    let standard_claims = IdentityClaims {
        sub: if compact {
            String::new()
        } else {
            pub_key.to_hex_string()
        },
        iss: if compact {
            String::new()
        } else {
            identity.did()?.to_string()
        },
        exp: (now + duration).as_secs(),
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

    encode_token(identity, &claims, format)
}

fn compact_ml_dsa(format: TokenFormat, key_type: KeyType) -> bool {
    format == TokenFormat::KeyReference && key_type == KeyType::MlDsa65
}

fn encode_token<I, T>(identity: &I, claims: &T, format: TokenFormat) -> Result<Vec<u8>>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let key_type = identity.pub_key().key_type();
    let identity_key_type = IdentityKeyType::try_from(key_type)?;
    let token = match key_type {
        KeyType::Ed25519 => encode_raw(EDDSA_ALG, claims, identity)?,
        KeyType::MlDsa65 if compact_ml_dsa(format, key_type) => {
            let key_reference = key_reference(identity_key_type, identity.pub_key().raw());
            encode_raw_key_reference(
                ML_DSA_65_ALG,
                &key_reference,
                KEY_REFERENCE_VERSION,
                claims,
                identity,
            )?
        }
        KeyType::MlDsa65 => encode_raw(ML_DSA_65_ALG, claims, identity)?,
        KeyType::Ed25519MlDsa65 => encode_raw(ED25519_ML_DSA_65_ALG, claims, identity)?,
        KeyType::Secp256k1 => encode_secp256k1(claims, identity)?,
        KeyType::Secp256r1 => encode_secp256r1(claims, identity)?,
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
    I: SigningIdentity + ?Sized,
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
    from_token_with_resolver(data, &ConfiguredKeys)
}

/// Extracts an identity from a JWT bearer token using `resolver` for compact
/// key references. Legacy self-contained tokens need no resolver.
pub fn from_token_with_resolver<R>(data: &[u8], resolver: &R) -> Result<TokenIdentity>
where
    R: KeyResolver + ?Sized,
{
    let token_str = std::str::from_utf8(data)
        .map_err(|e| Error::TokenDecoding(format!("invalid UTF-8: {}", e)))?;

    // ES256K isn't in jsonwebtoken's Algorithm enum, so we parse manually.
    let header = parse_header(token_str)?;
    let header_alg = header.alg;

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

    let claims = decode_claims(token_str)?;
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

    let compact = match header.version {
        None => false,
        Some(KEY_REFERENCE_VERSION) => true,
        Some(version) => {
            return Err(Error::TokenDecoding(format!(
                "unsupported token format version: {}",
                version
            )))
        }
    };

    let public_key = if compact {
        if key_type != IdentityKeyType::MlDsa65 {
            return Err(Error::InvalidClaimValue {
                claim: "key_type".to_string(),
                reason: "key-reference tokens are only defined for ML-DSA-65".to_string(),
            });
        }
        if !claims.sub.is_empty() || !claims.iss.is_empty() {
            return Err(Error::InvalidClaimValue {
                claim: "sub".to_string(),
                reason: "key-reference tokens omit sub and iss".to_string(),
            });
        }
        let key_reference = header.key_reference.ok_or_else(|| {
            Error::TokenDecoding("key-reference token is missing its kid header".to_string())
        })?;
        if !is_key_reference(&key_reference) {
            return Err(Error::TokenDecoding("invalid key reference".to_string()));
        }
        let resolved = resolver
            .resolve(&key_reference)
            .ok_or_else(|| Error::TokenDecoding("unknown key reference".to_string()))?;
        if resolved.key_type != key_type {
            return Err(Error::InvalidClaimValue {
                claim: "kid".to_string(),
                reason: "resolved key type does not match key_type claim".to_string(),
            });
        }
        // A resolver is a trait any caller can implement; the key it returns is
        // bound to the signed kid here rather than trusted.
        if crate::key_reference(resolved.key_type, &resolved.public_key) != key_reference {
            return Err(Error::TokenDecoding(
                "resolved key does not match key reference".to_string(),
            ));
        }
        let public_key = decode_public_key(&resolved.public_key, verification_key_type)?;
        verify_with_public_key(token_str, public_key.as_ref(), verification_key_type)?;
        public_key
    } else {
        let public_key = decode_public_key_from_claims(&claims, verification_key_type)?;
        verify_with_public_key(token_str, public_key.as_ref(), verification_key_type)?;
        public_key
    };

    let did_string = public_key.did().map_err(|e| Error::InvalidClaimValue {
        claim: "sub".to_string(),
        reason: format!("failed to derive DID: {}", e),
    })?;
    let did = Did::new_unchecked(did_string);

    if !compact {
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
