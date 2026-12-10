//! Actor-token verification for the P2P management channel.

use defra_core::RequestContext;
use identity::auth::{verify_bearer_signing_key_only, Caller, Rejection};

/// Verify an actor JWT and answer the caller it proves and the context its
/// request acts in, requiring its `aud` to name `expected_audience`.
///
/// `expected_audience` is the serving node's own peer-id string, so a token
/// minted for node X cannot be replayed against node Y.
pub fn verify_actor_token(
    token: &[u8],
    expected_audience: &str,
) -> crate::Result<(Caller, RequestContext)> {
    std::str::from_utf8(token)
        .map_err(|_| identity::Error::from(Rejection::InvalidToken))
        .and_then(|token| {
            let caller = verify_bearer_signing_key_only(token, &[expected_audience])?;
            let context = caller.context(token);
            Ok((caller, context))
        })
        .map_err(|source| crate::Error::ActorToken {
            context: "actor token rejected",
            source: crate::CapturedCause::new(source),
        })
}

/// Refuses a request whose token has expired since it was accepted: a token
/// accepted within the clock skew still acts only before its `exp`, so
/// nothing is dispatched at or after it, as the query runner refuses an HTTP
/// request then.
pub(crate) fn ensure_live(context: &RequestContext) -> Result<(), String> {
    match context.authorization_valid_now() {
        true => Ok(()),
        false => Err("request authorization expired before dispatch".to_owned()),
    }
}

#[cfg(test)]
pub(crate) fn mint_token_for(audience: &str) -> (Vec<u8>, identity::Did) {
    use identity::{Identity, RawIdentity};

    let private_key = crypto::generate_ed25519().unwrap();
    let id = RawIdentity::from_private_key(private_key).unwrap();
    let token = identity::new_token(
        &id,
        std::time::Duration::from_secs(300),
        Some(audience.to_string()),
        None,
    )
    .unwrap();
    let did = id.did().unwrap();
    (token, did)
}

/// A token for `audience` that expires at `exp`, which may be in the past:
/// up to the clock skew past it, the token is still accepted.
#[cfg(test)]
pub(crate) fn mint_token_expiring_at(audience: &str, exp: u64) -> Vec<u8> {
    use identity::{Identity, RawIdentity};

    let id = RawIdentity::from_private_key(crypto::generate_ed25519().unwrap()).unwrap();
    let claims = serde_json::json!({
        "sub": id.pub_key().to_hex_string(),
        "iss": id.did().unwrap().to_string(),
        "exp": exp,
        "nbf": exp - 600,
        "iat": exp - 600,
        "aud": [audience],
        "key_type": "ed25519",
    });
    identity::sign_claims(&id, &claims).unwrap()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.acp.bls_identity.other_verifiers")]
    fn a_bls_actor_token_is_refused() {
        let audience = "12D3KooW-THIS";
        let token = identity::testing::token(audience);
        assert_eq!(
            verify_actor_token(token.as_bytes(), audience)
                .unwrap_err()
                .to_string(),
            "actor token rejected: Bls12381 is not supported for identity operations"
        );
    }

    #[test]
    fn rejects_wrong_audience() {
        let (token, _did) = mint_token_for("12D3KooW-OTHER");
        assert_eq!(
            verify_actor_token(&token, "12D3KooW-THIS")
                .unwrap_err()
                .to_string(),
            "actor token rejected: auth token audience does not match the request host"
        );
    }

    /// The channel has no anonymous caller: a request handed no token, or a
    /// header-style one, is refused, never let in as no one.
    #[test]
    fn rejects_a_missing_token() {
        for token in [&b""[..], b"Bearer "] {
            assert_eq!(
                verify_actor_token(token, "12D3KooW-THIS")
                    .unwrap_err()
                    .to_string(),
                "actor token rejected: invalid auth token"
            );
        }
    }

    #[test]
    fn accepts_matching_audience_returns_did() {
        let (token, did) = mint_token_for("12D3KooW-THIS");
        let (caller, context) = verify_actor_token(&token, "12D3KooW-THIS").unwrap();
        assert_eq!(caller.did, did);
        assert_eq!(context.identity(), Some(did.as_str()));
    }
}
