//! When a voided request's authority runs out.
//!
//! A request is signed under a delegation that expires, and may carry an
//! operation identity whose first eight bytes are its own deadline (Unix
//! seconds, big-endian). Vera refuses it at execution once either has
//! passed, and an identity is never replaced to retry the same operation:
//! another identity could apply what the first one already did. A grant a
//! term voided and that is refused after its deadline is therefore not owed
//! again; it is reported as expired. A missing grant only denies.

use base64::Engine as _;

#[derive(serde::Deserialize)]
struct Claims {
    #[serde(default)]
    exp: Option<u64>,
    #[serde(default)]
    request: Option<Request>,
}

#[derive(serde::Deserialize)]
struct Request {
    id: Vec<u8>,
}

/// The earliest of `token`'s expiry and its operation identity's deadline,
/// read without checking the token: the deployment checked it when it
/// confirmed the request.
pub(crate) fn deadline(token: &str) -> Option<u64> {
    let payload = token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload)
        .ok()?;
    let claims: Claims = serde_json::from_slice(&bytes).ok()?;
    let identity = claims
        .request
        .and_then(|request| request.id.get(..8).map(<[u8]>::to_vec))
        .and_then(|head| head.try_into().ok())
        .map(u64::from_be_bytes);
    match (claims.exp, identity) {
        (Some(exp), Some(identity)) => Some(exp.min(identity)),
        (exp, identity) => exp.or(identity),
    }
}

/// Whether the authority `token` carries has run out at `now`, the newest
/// verified block time: identities and delegations end at their deadline,
/// exclusive.
pub(crate) fn lapsed(token: &str, now: u64) -> bool {
    deadline(token).is_some_and(|deadline| deadline <= now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token(claims: serde_json::Value) -> String {
        let encode = |value: serde_json::Value| {
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(value.to_string())
        };
        format!(
            "{}.{}.signature",
            encode(serde_json::json!({ "typ": "vera-delegation-v1+jwt" })),
            encode(claims)
        )
    }

    fn identity(deadline: u64) -> Vec<u8> {
        let mut id = deadline.to_be_bytes().to_vec();
        id.extend([7u8; 24]);
        id
    }

    #[test]
    fn the_earlier_of_the_delegation_and_the_identity_ends_the_authority() {
        let bound = token(serde_json::json!({
            "iss": "did:key:a", "exp": 2_000, "request": { "id": identity(1_500) }
        }));
        assert_eq!(deadline(&bound), Some(1_500));
        assert!(!lapsed(&bound, 1_499));
        assert!(lapsed(&bound, 1_500), "a deadline is exclusive");
        let plain = token(serde_json::json!({ "iss": "did:key:a", "exp": 2_000 }));
        assert_eq!(deadline(&plain), Some(2_000));
        assert!(!lapsed("not a token", u64::MAX));
    }
}
