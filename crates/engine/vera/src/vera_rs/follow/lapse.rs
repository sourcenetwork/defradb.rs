//! When a voided request's authority runs out.
//!
//! A request is signed under a delegation that expires, and may carry an
//! operation identity whose first eight bytes are its own deadline (Unix
//! seconds, big-endian). Vera judges both at the time of the block that
//! executes the request, as `bearer/window.rs` does: the delegation holds
//! through its `exp` (`now > exp` refuses it), and the identity until its
//! deadline, exclusive (`now >= deadline` refuses it). An identity is never
//! replaced to retry the same operation: another identity could apply what
//! the first one already did. A grant a term voided and that is refused
//! after its authority ran out is therefore not owed again, unless its
//! policy can subtract a relation, where a grant can take access away
//! (`lost.rs`).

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

/// The first second at which the authority `token` carries no longer holds:
/// the second after its `exp`, or its operation identity's deadline,
/// whichever comes first. Read without checking the token: the deployment
/// checked it when it confirmed the request.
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
    let after_exp = claims.exp.map(|exp| exp.saturating_add(1));
    match (after_exp, identity) {
        (Some(after_exp), Some(identity)) => Some(after_exp.min(identity)),
        (after_exp, identity) => after_exp.or(identity),
    }
}

/// Whether the authority `token` carries no longer holds at `block_time`,
/// the time of the block that refused the request: its delegation's `exp`
/// is before it, or its identity's deadline is at or before it.
pub(crate) fn lapsed(token: &str, block_time: u64) -> bool {
    deadline(token).is_some_and(|deadline| deadline <= block_time)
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
        assert!(lapsed(&bound, 1_500), "an identity's deadline is exclusive");
        let plain = token(serde_json::json!({ "iss": "did:key:a", "exp": 2_000 }));
        assert_eq!(deadline(&plain), Some(2_001));
        assert!(!lapsed("not a token", u64::MAX));
    }

    #[test]
    fn a_delegation_holds_through_its_exp_second_as_vera_judges_it() {
        let plain = token(serde_json::json!({ "iss": "did:key:a", "exp": 1_000 }));
        assert!(!lapsed(&plain, 1_000), "Vera acts under it at t == exp");
        assert!(lapsed(&plain, 1_001));
        let bound = token(serde_json::json!({
            "iss": "did:key:a", "exp": 1_000, "request": { "id": identity(1_200) }
        }));
        assert_eq!(deadline(&bound), Some(1_001));
        assert!(!lapsed(&bound, 1_000));
        assert!(lapsed(&bound, 1_001));
    }
}
