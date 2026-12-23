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

fn decode_claims(payload_b64: &str) -> Result<IdentityClaims> {
    let claims_bytes = URL_SAFE_NO_PAD
        .decode(payload_b64)
        .map_err(|e| Error::TokenDecoding(format!("invalid payload base64: {}", e)))?;

    serde_json::from_slice(&claims_bytes)
        .map_err(|e| Error::TokenDecoding(format!("invalid claims JSON: {}", e)))
}

fn decode_public_key_from_claims(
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

pub(crate) fn decode_and_verify(
    token: &str,
    key_type: KeyType,
) -> Result<(IdentityClaims, Box<dyn crypto::keys::PublicKey>)> {
    let jwt = parse_jwt(token)?;
    let claims = decode_claims(jwt.payload)?;
    let public_key = decode_public_key_from_claims(&claims, key_type)?;
    let signature = decode_signature(jwt.signature)?;
    let signature = match key_type {
        KeyType::Secp256k1 => der::k256_raw_to_der(&signature)?,
        KeyType::Secp256r1 => der::p256_raw_to_der(&signature)?,
        _ => signature,
    };

    let signing_input = format!("{}.{}", jwt.header, jwt.payload);
    verify_signature(public_key.as_ref(), &signing_input, &signature)?;

    Ok((claims, public_key))
}

pub(crate) fn parse_algorithm(token: &str) -> Result<String> {
    let header_part = token
        .split('.')
        .next()
        .ok_or_else(|| Error::TokenDecoding("invalid JWT format".to_string()))?;

    let header_bytes = URL_SAFE_NO_PAD
        .decode(header_part)
        .map_err(|e| Error::TokenDecoding(format!("invalid header base64: {}", e)))?;

    let header: serde_json::Value = serde_json::from_slice(&header_bytes)
        .map_err(|e| Error::TokenDecoding(format!("invalid header JSON: {}", e)))?;

    header["alg"]
        .as_str()
        .map(|s| s.to_string())
        .ok_or_else(|| Error::MissingClaim("alg".to_string()))
}
