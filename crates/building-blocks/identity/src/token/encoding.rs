//! JWT token encoding functions.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::Serialize;

use crate::error::Error;
use crate::{Result, SigningIdentity};

use super::der;

pub(crate) const ML_DSA_65_ALG: &str = "ML-DSA-65";
pub(crate) const ED25519_ML_DSA_65_ALG: &str = "EdDSA-MLDSA65";
pub(crate) const EDDSA_ALG: &str = "EdDSA";
pub(crate) const ES256K_ALG: &str = "ES256K";
pub(crate) const ES256_ALG: &str = "ES256";
pub(crate) const BLS_AUG_V1_ALG: &str = "BLS_AUG_V1";

fn build_signing_input<T>(header: serde_json::Value, claims: &T) -> Result<String>
where
    T: Serialize,
{
    let header_b64 = URL_SAFE_NO_PAD.encode(header.to_string().as_bytes());

    let claims_json = serde_json::to_string(claims)
        .map_err(|e| Error::TokenEncoding(format!("failed to serialize claims: {}", e)))?;
    let claims_b64 = URL_SAFE_NO_PAD.encode(claims_json.as_bytes());

    Ok(format!("{}.{}", header_b64, claims_b64))
}

pub(crate) fn encode_raw<I, T>(alg: &str, claims: &T, identity: &I) -> Result<String>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let header = serde_json::json!({
        "alg": alg,
        "typ": "JWT"
    });
    encode_with_header(header, claims, identity)
}

pub(crate) fn encode_raw_key_reference<I, T>(
    alg: &str,
    key_reference: &str,
    version: u64,
    claims: &T,
    identity: &I,
) -> Result<String>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let header = serde_json::json!({
        "alg": alg,
        "typ": "JWT",
        "ver": version,
        "kid": key_reference
    });
    encode_with_header(header, claims, identity)
}

fn encode_with_header<I, T>(header: serde_json::Value, claims: &T, identity: &I) -> Result<String>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let signing_input = build_signing_input(header, claims)?;

    let signature = identity
        .sign_message(signing_input.as_bytes())
        .map_err(|e| Error::TokenEncoding(format!("signing failed: {}", e)))?;

    let sig_b64 = URL_SAFE_NO_PAD.encode(&signature);
    Ok(format!("{}.{}", signing_input, sig_b64))
}

pub(crate) fn encode_secp256k1<I, T>(claims: &T, identity: &I) -> Result<String>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let signing_input = build_signing_input(
        serde_json::json!({
            "alg": ES256K_ALG,
            "typ": "JWT"
        }),
        claims,
    )?;

    let signature = identity
        .sign_message(signing_input.as_bytes())
        .map_err(|e| Error::TokenEncoding(format!("signing failed: {}", e)))?;

    let raw_sig = der::k256_der_to_raw(&signature)?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(&raw_sig);
    Ok(format!("{}.{}", signing_input, sig_b64))
}

pub(crate) fn encode_secp256r1<I, T>(claims: &T, identity: &I) -> Result<String>
where
    I: SigningIdentity + ?Sized,
    T: Serialize,
{
    let signing_input = build_signing_input(
        serde_json::json!({
            "alg": ES256_ALG,
            "typ": "JWT"
        }),
        claims,
    )?;

    let signature = identity
        .sign_message(signing_input.as_bytes())
        .map_err(|e| Error::TokenEncoding(format!("signing failed: {}", e)))?;

    // ES256 JWT uses raw R||S (64 bytes), same as ES256K but on the P-256 curve.
    let raw_sig = der::p256_der_to_raw(&signature)?;
    let sig_b64 = URL_SAFE_NO_PAD.encode(&raw_sig);
    Ok(format!("{}.{}", signing_input, sig_b64))
}
