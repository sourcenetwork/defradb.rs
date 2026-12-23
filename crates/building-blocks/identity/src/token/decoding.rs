//! JWT token decoding and verification functions.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};

use crypto::{public_key_from_bytes, KeyType};

use crate::error::Error;
use crate::Result;

use super::claims::IdentityClaims;
use super::der;

struct JwtParts<'a> {
    header: &'a str,
    payload: &'a str,
    signature: &'a str,
}

pub(super) struct TokenHeader {
    pub alg: String,
    pub version: Option<u64>,
    pub key_reference: Option<String>,
}

fn parse_jwt(token: &str) -> Result<JwtParts<'_>> {
    let parts: Vec<&str> = token.split('.').collect();
    if parts.len() != 3 {
        return Err(Error::TokenDecoding("invalid JWT format".to_string()));
    }
    Ok(JwtParts {
        header: parts[0],
        payload: parts[1],
        signature: parts[2],
    })
}

fn decode_claim_payload(payload_b64: &str) -> Result<IdentityClaims> {
    let claims_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|e| Error::TokenDecoding(format!("invalid payload base64: {}", e)))?;

    serde_json::from_slice(&claims_bytes)
        .map_err(|e| Error::TokenDecoding(format!("invalid claims JSON: {}", e)))
}

pub(super) fn decode_public_key_from_claims(
    claims: &IdentityClaims,
    key_type: KeyType,
) -> Result<Box<dyn crypto::keys::PublicKey>> {
    let pub_key_bytes = hex::decode(&claims.sub).map_err(|e| Error::InvalidClaimValue {
        claim: "sub".to_string(),
        reason: format!("invalid hex: {}", e),
    })?;

    public_key_from_bytes(key_type, &pub_key_bytes).map_err(|e| Error::InvalidClaimValue {
        claim: "sub".to_string(),
        reason: format!("invalid public key: {}", e),
    })
}

pub(super) fn decode_public_key(
    public_key: &[u8],
    key_type: KeyType,
) -> Result<Box<dyn crypto::keys::PublicKey>> {
    public_key_from_bytes(key_type, public_key).map_err(|e| Error::InvalidClaimValue {
        claim: "kid".to_string(),
        reason: format!("invalid public key: {}", e),
    })
}

fn decode_signature(sig_b64: &str) -> Result<Vec<u8>> {
    URL_SAFE_NO_PAD
        .decode(sig_b64)
        .map_err(|e| Error::TokenDecoding(format!("invalid signature base64: {}", e)))
}

fn verify_signature(
    public_key: &dyn crypto::keys::PublicKey,
    signing_input: &str,
    signature: &[u8],
) -> Result<()> {
    public_key
        .verify(signing_input.as_bytes(), signature)
        .map(|_| ())
        .map_err(|e| Error::TokenDecoding(format!("verification error: {}", e)))
}

fn header_json(token: &str) -> Result<serde_json::Value> {
    let header_part = token
        .split('.')
        .next()
        .ok_or_else(|| Error::TokenDecoding("invalid JWT format".to_string()))?;

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_part)
        .map_err(|e| Error::TokenDecoding(format!("invalid header base64: {}", e)))?;

    serde_json::from_slice(&header_bytes)
        .map_err(|e| Error::TokenDecoding(format!("invalid header JSON: {}", e)))
}

/// Whether the header names a `ver` or `kid`, whatever their values.
pub(super) fn header_names_key_reference(token: &str) -> bool {
    header_json(token).is_ok_and(|header| {
        ["ver", "kid"]
            .iter()
            .any(|name| header.get(name).is_some_and(|value| !value.is_null()))
    })
}

pub(super) fn parse_header(token: &str) -> Result<TokenHeader> {
    let header = header_json(token)?;

    let alg = header["alg"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| Error::MissingClaim("alg".to_string()))?;
    let version = match header.get("ver") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_u64()
                .ok_or_else(|| Error::TokenDecoding("invalid token format version".to_string()))?,
        ),
    };
    let key_reference = match header.get("kid") {
        None | Some(serde_json::Value::Null) => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| Error::TokenDecoding("invalid kid header".to_string()))?
                .to_owned(),
        ),
    };
    Ok(TokenHeader {
        alg,
        version,
        key_reference,
    })
}

pub(super) fn decode_claims(token: &str) -> Result<IdentityClaims> {
    decode_claim_payload(parse_jwt(token)?.payload)
}

pub(super) fn verify_with_public_key(
    token: &str,
    public_key: &dyn crypto::keys::PublicKey,
    key_type: KeyType,
) -> Result<()> {
    let jwt = parse_jwt(token)?;
    let signature = decode_signature(jwt.signature)?;
    let signature = match key_type {
        KeyType::Secp256k1 => der::k256_raw_to_der(&signature)?,
        KeyType::Secp256r1 => der::p256_raw_to_der(&signature)?,
        _ => signature,
    };
    verify_signature(
        public_key,
        &format!("{}.{}", jwt.header, jwt.payload),
        &signature,
    )
}
