//! Key type parsing and public key validation for FFI identity operations.

pub(crate) fn parse_signing_key_type(
    key_type: &str,
) -> Result<defra_core::signing::SigningKeyType, String> {
    key_type.parse()
}

pub(crate) fn parse_crypto_key_type(
    key_type: defra_core::signing::SigningKeyType,
) -> Result<crypto::KeyType, String> {
    match key_type {
        defra_core::signing::SigningKeyType::Ed25519 => Ok(crypto::KeyType::Ed25519),
        defra_core::signing::SigningKeyType::Secp256k1 => Ok(crypto::KeyType::Secp256k1),
        defra_core::signing::SigningKeyType::Secp256r1 => Ok(crypto::KeyType::Secp256r1),
        defra_core::signing::SigningKeyType::MlDsa65 => Ok(crypto::KeyType::MlDsa65),
        defra_core::signing::SigningKeyType::Ed25519MlDsa65 => Ok(crypto::KeyType::Ed25519MlDsa65),
        defra_core::signing::SigningKeyType::BlsAugV1 => Ok(crypto::KeyType::Bls12381),
        other => Err(format!("unsupported signing key type: {}", other)),
    }
}

/// The canonical bytes of the key `public_key_bytes` holds, once it is the key
/// of `did`: its `raw` form, which is a compressed point for the secp256
/// curves whether the host gave a compressed or an uncompressed one.
///
/// A signed block records the signer's hex as written, so a registration keeps
/// only this form: another spelling of the same key (an uncompressed point)
/// would give a document another ID.
pub(crate) fn canonical_public_key_bytes(
    did: &str,
    public_key_bytes: &[u8],
    key_type: defra_core::signing::SigningKeyType,
) -> Result<Vec<u8>, String> {
    let crypto_key_type = parse_crypto_key_type(key_type)?;
    let public_key = crypto::public_key_from_bytes(crypto_key_type, public_key_bytes)
        .map_err(|error| format!("invalid public key bytes: {}", error))?;
    let derived_did = public_key
        .did()
        .map_err(|error| format!("failed to derive DID from public key: {}", error))?;
    if derived_did != did {
        return Err(format!(
            "public key DID mismatch: expected {}, derived {}",
            did, derived_did
        ));
    }
    Ok(public_key.raw_owned())
}

/// The bytes of `public_key_hex`, which is the key in lowercase hex: capitals
/// are another spelling of the key's hex, so they are refused.
pub(crate) fn decode_lowercase_hex(public_key_hex: &str) -> Result<Vec<u8>, String> {
    if public_key_hex.bytes().any(|byte| byte.is_ascii_uppercase()) {
        return Err("public key hex must be lowercase".to_string());
    }
    hex::decode(public_key_hex).map_err(|error| format!("invalid public key hex: {}", error))
}
