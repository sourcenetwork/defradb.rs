use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde_json::{Map, Value};
use web_time::{SystemTime, UNIX_EPOCH};

use crate::token::DEFAULT_CLOCK_SKEW_SECONDS;
use crate::{from_token, IdentityKeyType};

use super::{Caller, Rejection};

/// Checks `token` and answers the caller it proves. It is accepted when its
/// claims name a key type and a public key of that type, its signature
/// verifies against that key and its issuer is that key's DID, `nbf` and
/// `exp` bracket now within [`DEFAULT_CLOCK_SKEW_SECONDS`], and its `aud`
/// names one of `audiences`. A token failing several checks is refused for
/// the first, in that order.
///
/// The skew covers this check only: the caller's `expires_at` is the
/// token's own `exp`, so a request it makes is dispatched only before `exp`,
/// as Go, which takes no skew, never acts on a token past its `exp`.
///
/// This is the HTTP API's check, which is the one surface that accepts a
/// verify-only key such as [`IdentityKeyType::Bls12381`].
pub fn verify_bearer(token: &str, audiences: &[&str]) -> crate::Result<Caller> {
    Ok(check_bearer(token, audiences)?)
}

/// [`verify_bearer`]'s check, answering why a token is refused.
pub(super) fn check_bearer(token: &str, audiences: &[&str]) -> Result<Caller, Rejection> {
    verify(token, audiences, VerifyOnlyKeys::Accepted)
}

/// [`verify_bearer`] as every surface but the HTTP API runs it: a key type
/// that can only verify a token is refused as unsupported before the
/// token's lifetime is read, so a Postgres password, a peer's
/// identity-challenge answer and a P2P management actor token all answer
/// `Bls12381 is not supported for identity operations` and not a time.
pub fn verify_bearer_signing_key_only(token: &str, audiences: &[&str]) -> crate::Result<Caller> {
    Ok(check_bearer_signing_key_only(token, audiences)?)
}

/// [`verify_bearer_signing_key_only`]'s check, answering why a token is
/// refused.
pub(super) fn check_bearer_signing_key_only(
    token: &str,
    audiences: &[&str],
) -> Result<Caller, Rejection> {
    verify(token, audiences, VerifyOnlyKeys::Refused)
}

/// Whether a surface accepts a verify-only key: only the HTTP API does.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VerifyOnlyKeys {
    Accepted,
    Refused,
}

/// The one check, shared by every door.
fn verify(
    token: &str,
    audiences: &[&str],
    verify_only_keys: VerifyOnlyKeys,
) -> Result<Caller, Rejection> {
    let token = from_token(token.as_bytes()).map_err(|_| unparsed(token))?;
    if verify_only_keys == VerifyOnlyKeys::Refused && token.key_type() == IdentityKeyType::Bls12381
    {
        return Err(Rejection::UnsupportedKeyType(crypto::KeyType::Bls12381));
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|_| Rejection::InvalidToken)?
        .as_secs();
    let claims = &token.claims;
    if claims.nbf > now.saturating_add(DEFAULT_CLOCK_SKEW_SECONDS) {
        return Err(Rejection::NotYetValid);
    }
    if claims.exp.saturating_add(DEFAULT_CLOCK_SKEW_SECONDS) < now {
        return Err(Rejection::Expired);
    }
    let named = claims.aud.as_deref().unwrap_or_default();
    if named.is_empty() {
        return Err(Rejection::MissingAudience);
    }
    if !named.iter().any(|name| audiences.contains(&name.as_str())) {
        return Err(Rejection::AudienceMismatch);
    }
    Ok(Caller {
        did: token.did.clone(),
        expires_at: claims.exp,
    })
}

/// Why `token`, which does not parse as a genuine token, is refused: one
/// that is not framed as a JWT is an invalid token; of a framed one, a
/// missing key type or a subject that is no key are said, anything else is
/// an invalid token. Only a refused token pays for reading its claims twice.
fn unparsed(token: &str) -> Rejection {
    let Some(claims) = claims_of(token) else {
        return Rejection::InvalidToken;
    };
    let Some(Value::String(key_type)) = claims.get("key_type") else {
        return Rejection::MissingKeyType;
    };
    let Ok(key_type) = key_type.parse::<IdentityKeyType>() else {
        return Rejection::InvalidSubject;
    };
    if crate::token::uses_key_reference(token) {
        return Rejection::InvalidToken;
    }
    let subject = claims
        .get("sub")
        .and_then(Value::as_str)
        .and_then(|subject| hex::decode(subject).ok());
    match subject
        .map(|subject| crypto::public_key_from_bytes(key_type.to_crypto_key_type(), &subject))
    {
        Some(Ok(_)) => Rejection::InvalidToken,
        _ => Rejection::InvalidSubject,
    }
}

/// The claims `token` carries, unchecked, when it is framed as a JWT: three
/// base64url parts, a header and claims that are JSON objects, and a
/// signature. `None` for anything else, which has no claims to read.
pub(super) fn claims_of(token: &str) -> Option<Map<String, Value>> {
    let mut parts = token.split('.');
    let (Some(header), Some(claims), Some(signature), None) =
        (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return None;
    };
    json_object(header)?;
    URL_SAFE_NO_PAD.decode(signature).ok()?;
    json_object(claims)
}

/// The JSON object the base64url `part` encodes.
fn json_object(part: &str) -> Option<Map<String, Value>> {
    let bytes = URL_SAFE_NO_PAD.decode(part).ok()?;
    match serde_json::from_slice(&bytes).ok()? {
        Value::Object(object) => Some(object),
        _ => None,
    }
}
