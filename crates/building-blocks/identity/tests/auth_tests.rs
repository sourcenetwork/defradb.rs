//! The bearer check every surface runs: each refusal and its reason, the
//! anonymous request, and the context a caller acts in.

use std::time::{SystemTime, UNIX_EPOCH};

use crypto::generate_ed25519;
use identity::auth::{
    authenticate, bearer_of, request_context, verify_bearer, Caller, DelegationCheck, NoDelegation,
    Rejection,
};
use identity::{sign_claims, Identity, RawIdentity};
use serde_json::{json, Map, Value};

const AUDIENCE: &str = "node.example:9181";

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn signer() -> RawIdentity {
    RawIdentity::from_private_key(generate_ed25519().unwrap()).unwrap()
}

/// A token `identity` signs over valid claims for [`AUDIENCE`], with each
/// key of `changes` replacing its claim, or removing it when `null`.
fn token(identity: &RawIdentity, changes: Value) -> String {
    let now = now();
    let mut claims: Map<String, Value> = json!({
        "sub": identity.pub_key().to_hex_string(),
        "iss": identity.did().unwrap().to_string(),
        "exp": now + 300,
        "nbf": now,
        "iat": now,
        "aud": [AUDIENCE],
        "key_type": "ed25519",
    })
    .as_object()
    .unwrap()
    .clone();
    for (claim, value) in changes.as_object().unwrap() {
        match value {
            Value::Null => claims.remove(claim),
            value => claims.insert(claim.clone(), value.clone()),
        };
    }
    String::from_utf8(sign_claims(identity, &claims).unwrap()).unwrap()
}

fn refused(token: &str) -> Rejection {
    match verify_bearer(token, &[AUDIENCE]).unwrap_err() {
        identity::Error::Rejected(rejection) => rejection,
        other => panic!("a refused token answers a rejection, not {other}"),
    }
}

#[test]
fn a_valid_token_proves_its_signer_until_its_expiry() {
    let identity = signer();
    let exp = now() + 300;
    let caller = verify_bearer(&token(&identity, json!({ "exp": exp })), &[AUDIENCE]).unwrap();
    assert_eq!(caller.did, identity.did().unwrap());
    assert_eq!(caller.expires_at, exp);
}

#[test]
fn any_expected_audience_the_token_names_is_enough() {
    let token = token(&signer(), json!({ "aud": ["public.example", "other"] }));
    assert!(verify_bearer(&token, &[AUDIENCE, "public.example"]).is_ok());
    assert_eq!(refused(&token), Rejection::AudienceMismatch);
}

#[test]
fn each_failed_check_is_refused_with_gos_reason() {
    let identity = signer();
    let past = now() - 3600;
    let future = now() + 3600;
    let cases = [
        (
            token(&identity, json!({ "exp": past, "nbf": past - 10 })),
            "auth token has expired",
        ),
        (
            token(&identity, json!({ "nbf": future })),
            "auth token is not yet valid",
        ),
        (
            token(&identity, json!({ "aud": null })),
            "auth token is missing the audience claim",
        ),
        (
            token(&identity, json!({ "aud": [] })),
            "auth token is missing the audience claim",
        ),
        (
            token(&identity, json!({ "aud": ["other.example"] })),
            "auth token audience does not match the request host",
        ),
        (
            token(&identity, json!({ "key_type": null })),
            "auth token is missing or has an invalid key type claim",
        ),
        (
            token(&identity, json!({ "key_type": 7 })),
            "auth token is missing or has an invalid key type claim",
        ),
        (
            token(&identity, json!({ "sub": "not-a-key" })),
            "auth token subject is not a valid public key",
        ),
        (
            token(&identity, json!({ "key_type": "rsa" })),
            "auth token subject is not a valid public key",
        ),
        (
            token(
                &identity,
                json!({ "iss": signer().did().unwrap().to_string() }),
            ),
            "invalid auth token",
        ),
        ("not-a-jwt".to_owned(), "invalid auth token"),
        // Claims that read as `{}` in a token that is not framed as a JWT:
        // a fourth part, a header that is no JSON, a signature that is no
        // base64url. Framed, the same claims lack a key type.
        ("x.e30.x.x".to_owned(), "invalid auth token"),
        ("x.e30.AA".to_owned(), "invalid auth token"),
        ("e30.e30.x".to_owned(), "invalid auth token"),
        (
            "e30.e30.AA".to_owned(),
            "auth token is missing or has an invalid key type claim",
        ),
    ];
    for (token, reason) in cases {
        assert_eq!(refused(&token).to_string(), reason, "{token}");
    }
}

#[test]
fn a_forged_signature_is_an_invalid_token() {
    let identity = signer();
    let genuine = token(&identity, json!({}));
    let forged = token(&signer(), json!({}));
    let (head, _) = genuine.rsplit_once('.').unwrap();
    let (_, signature) = forged.rsplit_once('.').unwrap();
    assert_eq!(
        refused(&format!("{head}.{signature}")),
        Rejection::InvalidToken
    );
}

/// A genuinely signed token for this node that lacks `iat` is no identity
/// token: its claims do not read, so it is an invalid token.
#[test]
fn a_token_without_iat_is_an_invalid_token() {
    let token = token(&signer(), json!({ "iat": null }));
    assert_eq!(refused(&token), Rejection::InvalidToken);
}

#[test]
fn no_token_is_anonymous_and_another_scheme_is_invalid() {
    assert_eq!(bearer_of(None).unwrap(), None);
    assert_eq!(bearer_of(Some("Bearer ")).unwrap(), None);
    assert_eq!(bearer_of(Some("bearer  x ")).unwrap(), Some("x"));
    assert!(matches!(
        bearer_of(Some("Basic x")),
        Err(identity::Error::Rejected(Rejection::InvalidToken))
    ));

    let anonymous = authenticate(None, &[AUDIENCE], &NoDelegation).unwrap();
    assert!(anonymous.caller.is_none());
    assert_eq!(anonymous.context.identity(), None);
    assert_eq!(anonymous.context.authorization_expiration(), None);
}

#[test]
fn an_authenticated_request_acts_as_its_caller_with_its_token() {
    let identity = signer();
    let exp = now() + 300;
    let token = token(&identity, json!({ "exp": exp }));
    let did = identity.did().unwrap();
    let authenticated =
        authenticate(Some(&format!("Bearer {token}")), &[AUDIENCE], &NoDelegation).unwrap();
    let context = authenticated.context;
    assert_eq!(context.identity(), Some(did.as_str()));
    assert_eq!(context.bearer_token_for(did.as_str()), Some(token.clone()));
    assert_eq!(context.authorization_expiration(), Some(exp));

    let embedded = request_context(Some(&did), Some(&token), Some(exp));
    assert_eq!(embedded.identity(), context.identity());
    assert_eq!(
        embedded.bearer_token_for(did.as_str()),
        context.bearer_token_for(did.as_str())
    );
    assert_eq!(
        embedded.authorization_expiration(),
        context.authorization_expiration()
    );
}

/// A delegation verifier owning its error, as the HTTP surface does.
#[derive(Debug, thiserror::Error)]
enum Refused {
    #[error("outside its window")]
    Window,
    #[error(transparent)]
    Rejected(#[from] Rejection),
}

struct Delegations {
    caller: Caller,
    accept: bool,
}

impl DelegationCheck for Delegations {
    type Error = Refused;

    fn caller_of_delegation(&self, token: &str) -> Option<Result<Caller, Refused>> {
        (token == "delegation").then(|| match self.accept {
            true => Ok(self.caller.clone()),
            false => Err(Refused::Window),
        })
    }
}

#[test]
fn a_delegation_is_checked_by_its_verifier_not_by_audience() {
    let identity = signer();
    let caller = Caller {
        did: identity.did().unwrap(),
        expires_at: now() + 60,
    };
    let accepting = Delegations {
        caller: caller.clone(),
        accept: true,
    };
    let authenticated = authenticate(Some("Bearer delegation"), &[AUDIENCE], &accepting).unwrap();
    assert_eq!(authenticated.caller, Some(caller.clone()));

    let refusing = Delegations {
        caller,
        accept: false,
    };
    assert!(matches!(
        authenticate(Some("Bearer delegation"), &[AUDIENCE], &refusing),
        Err(Refused::Window)
    ));
    assert!(matches!(
        authenticate(Some("Bearer other"), &[AUDIENCE], &refusing),
        Err(Refused::Rejected(Rejection::InvalidToken))
    ));
}
