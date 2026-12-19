//! The delegations an actor gives a node's vera.rs worker, signed and checked
//! as vera.rs verifies them.

use std::time::{SystemTime, UNIX_EPOCH};

use k256::ecdsa::VerifyingKey;
use vera_crypto::jwt::DelegationScope;

use crate::signer::{admission, DelegationAlgorithm, DelegationSigner, SignerError};

/// A delegation `signer` gives `subject` for vera.rs ACP policy commands.
pub async fn create_bearer_token(
    signer: &dyn DelegationSigner,
    issuer: &str,
    subject: &str,
    deployment_id: u64,
    expiry_secs: u64,
) -> crate::Result<String> {
    create_scoped_bearer_token(
        signer,
        issuer,
        subject,
        deployment_id,
        expiry_secs,
        DelegationScope::PolicyCommands,
    )
    .await
}

/// The delegation a caller presents to a node so that the node's vera.rs ACP
/// acts for it: `signer` lets `audience.worker` submit its policy commands on
/// `audience.deployment` for `lifetime`.
///
/// A caller reads the audience from the node's light client status.
pub async fn caller_delegation(
    signer: &dyn DelegationSigner,
    audience: &acp::DelegationAudience,
    lifetime: std::time::Duration,
) -> crate::Result<String> {
    create_bearer_token(
        signer,
        &crate::did_spelling::wire(signer.did()),
        &audience.worker,
        audience.deployment,
        lifetime.as_secs(),
    )
    .await
}

/// A delegation for one scope, issued under the spelling `issuer` gives.
///
/// vera.rs takes every spelling of a secp256k1 issuer (either point encoding,
/// in base58btc or base64url) as the same actor, and an Ed25519 or P-256
/// issuer under its one base58btc canonical DID.
pub async fn create_scoped_bearer_token(
    signer: &dyn DelegationSigner,
    issuer: &str,
    subject: &str,
    deployment_id: u64,
    expiry_secs: u64,
    scope: DelegationScope,
) -> crate::Result<String> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|e| BearerError::Time(e.to_string()))?
        .as_secs();
    create_scoped_bearer_token_at(
        signer,
        issuer,
        subject,
        deployment_id,
        expiry_secs,
        scope,
        now,
    )
    .await
}

/// [`create_scoped_bearer_token`] as it is issued at `now`, in seconds since
/// the epoch.
pub async fn create_scoped_bearer_token_at(
    signer: &dyn DelegationSigner,
    issuer: &str,
    subject: &str,
    deployment_id: u64,
    expiry_secs: u64,
    scope: DelegationScope,
    now: u64,
) -> crate::Result<String> {
    let key = admission::parse_actor_key(signer).map_err(BearerError::from)?;
    if !key.names(issuer) {
        return Err(BearerError::Issuer.into());
    }

    let expiry = now
        .checked_add(expiry_secs)
        .filter(|expiry| *expiry > now)
        .ok_or_else(|| BearerError::Time("invalid delegation lifetime".into()))?;
    let header = base64url_encode(header(signer.algorithm()));
    let claims = Claims {
        aud: format!("vera:{deployment_id}"),
        exp: expiry,
        iat: now,
        iss: issuer,
        nbf: not_before(now),
        scope,
        sub: subject,
    };
    let payload_json =
        serde_json::to_string(&claims).map_err(|e| BearerError::Claims(e.to_string()))?;
    let payload = base64url_encode(payload_json.as_bytes());

    let message = format!("{}.{}", header, payload);
    readable(subject, &message)?;
    let signature = sign(signer, message.as_bytes()).await?;
    admission::admit(signer, &key, message.as_bytes(), &signature).map_err(BearerError::from)?;
    let sig_b64 = base64url_encode(&signature);

    Ok(format!("{}.{}", message, sig_b64))
}

async fn sign(signer: &dyn DelegationSigner, message: &[u8]) -> crate::Result<Vec<u8>> {
    signer.sign(message).await.map_err(|error| match error {
        crate::Error::Signer(source) => BearerError::Signer(source).into(),
        other => other,
    })
}

/// The first second a delegation issued at `now` holds: set back by the
/// [`acp::CLOCK_SKEW_ALLOWANCE`], so a signer whose clock runs ahead of the
/// provider's by no more than that is not refused. vera.rs's own client sets
/// a plain delegation back by the same 30 seconds.
fn not_before(now: u64) -> u64 {
    now.saturating_sub(acp::CLOCK_SKEW_ALLOWANCE.as_secs())
}

/// The claims of a delegation, in the order they are written into the token.
///
/// A struct fixes that order. A `serde_json` map would order its keys by
/// whether another crate in the build enabled `serde_json/preserve_order`,
/// and the token's bytes would move with it. The order is the sorted one,
/// which is what a map gives without that feature.
#[derive(serde::Serialize)]
struct Claims<'a> {
    aud: String,
    exp: u64,
    iat: u64,
    iss: &'a str,
    nbf: u64,
    scope: DelegationScope,
    sub: &'a str,
}

fn header(algorithm: DelegationAlgorithm) -> &'static [u8] {
    match algorithm {
        DelegationAlgorithm::Es256k => br#"{"alg":"ES256K","typ":"vera-delegation-v1+jwt"}"#,
        DelegationAlgorithm::EdDsa => br#"{"alg":"EdDSA","typ":"vera-delegation-v1+jwt"}"#,
        DelegationAlgorithm::Es256 => br#"{"alg":"ES256","typ":"vera-delegation-v1+jwt"}"#,
    }
}

/// The `did:key` of `key` from its compressed or its uncompressed encoding.
pub fn did_from_key(key: &VerifyingKey, compressed: bool) -> String {
    let encoded_key = key.to_sec1_point(compressed);
    // multicodec prefix for secp256k1-pub: 0xe7 0x01
    let mut multicodec = vec![0xe7, 0x01];
    multicodec.extend_from_slice(encoded_key.as_bytes());
    let encoded = bs58::encode(&multicodec).into_string();
    format!("did:key:z{}", encoded)
}

#[cfg(test)]
pub(crate) fn did_from_signing_key(key: &k256::ecdsa::SigningKey, compressed: bool) -> String {
    did_from_key(key.verifying_key(), compressed)
}

/// How much of a token vera.rs reads: a longer one is refused before a claim
/// is parsed.
const MAX_TOKEN_BYTES: usize = 16 * 1024;

/// A 64-byte signature in unpadded base64url.
const SIGNATURE_CHARS: usize = 86;

/// Refuses, before anything is signed, a token vera.rs would not take
/// whatever its signature: one with no subject, or one longer than
/// [`MAX_TOKEN_BYTES`] once `message` carries its signature.
fn readable(subject: &str, message: &str) -> Result<(), BearerError> {
    if subject.is_empty() {
        return Err(BearerError::Subject);
    }
    let bytes = message.len() + 1 + SIGNATURE_CHARS;
    if bytes > MAX_TOKEN_BYTES {
        return Err(BearerError::Size { bytes });
    }
    Ok(())
}

fn base64url_encode(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum BearerError {
    #[error("issuer DID is not a spelling vera.rs takes for the signing key")]
    Issuer,

    #[error("system time error: {0}")]
    Time(String),

    #[error("delegation claims could not be encoded: {0}")]
    Claims(String),

    #[error(transparent)]
    Signer(#[from] SignerError),

    #[cfg(feature = "policy-commands")]
    #[error("a delegation bound to one request lasts between 1 and {} seconds", request::MAX_REQUEST_LIFETIME.as_secs())]
    RequestLifetime,

    #[error("the node does not report its deployment's genesis identity")]
    NoGenesisIdentity,

    #[cfg(feature = "policy-commands")]
    #[error("the command has no digest: {0}")]
    Command(#[from] crate::CommandError),

    #[error("a delegation names the actor it is given to")]
    Subject,

    #[error(
        "the delegation would be {bytes} bytes, and vera.rs reads no more than {MAX_TOKEN_BYTES}"
    )]
    Size { bytes: usize },
}

#[cfg(test)]
mod issuer_spellings;
#[cfg(test)]
mod key_types;
#[cfg(feature = "policy-commands")]
mod request;

#[cfg(feature = "policy-commands")]
pub use request::{
    request_delegation, request_delegation_at, RequestBinding, MAX_REQUEST_LIFETIME,
};
#[cfg(test)]
mod pinned;
#[cfg(test)]
mod readable_tests;

#[cfg(test)]
mod tests {
    use base64::Engine;
    use k256::ecdsa::signature::hazmat::PrehashVerifier;
    use k256::ecdsa::SigningKey;
    use k256::ecdsa::{Signature, VerifyingKey};
    use serde_json::Value;
    use sha2::{Digest, Sha256};

    use super::*;
    use crate::signer::Secp256k1Signer;

    #[nuclei::test]
    async fn bearer_token_uses_vera_rs_es256k_shape() {
        let signing_key = SigningKey::from_slice(&[7u8; 32]).expect("valid signing key");
        let signer = Secp256k1Signer::from_slice(&[7u8; 32]).expect("valid signing key");
        let subject = "did:key:zSubject\",\"scope\":\"other";
        let issuer = did_from_signing_key(&signing_key, false);
        let token = create_bearer_token(&signer, &issuer, subject, 9001, 300)
            .await
            .expect("bearer token");
        let parts: Vec<_> = token.split('.').collect();
        assert_eq!(parts.len(), 3);

        let decoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let header: Value = serde_json::from_slice(&decoder.decode(parts[0]).expect("header b64"))
            .expect("header json");
        assert_eq!(header["alg"], "ES256K");
        assert_eq!(header["typ"], "vera-delegation-v1+jwt");

        let payload: Value =
            serde_json::from_slice(&decoder.decode(parts[1]).expect("payload b64"))
                .expect("payload json");
        assert_eq!(payload["sub"], subject);
        assert_eq!(payload["iss"], issuer);
        assert_eq!(payload["aud"], "vera:9001");
        assert_eq!(payload["scope"], "acp:policy");
        assert_eq!(
            payload["exp"].as_u64().unwrap() - payload["iat"].as_u64().unwrap(),
            300
        );

        let issuer = payload["iss"].as_str().expect("issuer");
        let did_bytes = bs58::decode(issuer.strip_prefix("did:key:z").expect("did:key"))
            .into_vec()
            .expect("did base58");
        let issuer_pubkey = signing_key.verifying_key().to_sec1_point(false);
        assert_eq!(&did_bytes[..2], &[0xe7, 0x01]);
        assert_eq!(&did_bytes[2..], issuer_pubkey.as_bytes());

        let sig_bytes = decoder.decode(parts[2]).expect("signature b64");
        let signature = Signature::from_slice(&sig_bytes).expect("signature bytes");
        let digest = Sha256::digest(format!("{}.{}", parts[0], parts[1]).as_bytes());
        VerifyingKey::from_sec1_bytes(issuer_pubkey.as_bytes())
            .expect("issuer public key")
            .verify_prehash(digest.as_ref(), &signature)
            .expect("signature verifies");
    }

    #[nuclei::test]
    async fn a_scoped_token_keeps_the_issuer_spelling_it_was_given() {
        let key = SigningKey::from_slice(&[7u8; 32]).expect("valid signing key");
        let signer = Secp256k1Signer::from_slice(&[7u8; 32]).expect("valid signing key");
        let decoder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        for compressed in [false, true] {
            let issuer = did_from_signing_key(&key, compressed);
            let token = create_scoped_bearer_token(
                &signer,
                &issuer,
                "did:key:zSubject",
                9001,
                300,
                DelegationScope::CreatePolicy,
            )
            .await
            .expect("scoped token");
            let payload: Value = serde_json::from_slice(
                &decoder
                    .decode(token.split('.').nth(1).expect("payload"))
                    .expect("payload b64"),
            )
            .expect("payload json");
            assert_eq!(payload["iss"], issuer);
            assert_eq!(payload["scope"], "acp:policy:create");
        }
    }

    #[nuclei::test]
    async fn invalid_lifetime_is_rejected() {
        let key = SigningKey::from_slice(&[7u8; 32]).unwrap();
        let signer = Secp256k1Signer::from_slice(&[7u8; 32]).unwrap();
        let issuer = did_from_signing_key(&key, true);
        for lifetime in [0, u64::MAX] {
            assert!(
                create_bearer_token(&signer, &issuer, "did:key:zSubject", 9001, lifetime)
                    .await
                    .is_err()
            );
        }
        assert!(
            create_bearer_token(&signer, &issuer, "did:key:zSubject", 9001, 300)
                .await
                .is_ok()
        );
        let other = SigningKey::from_slice(&[8u8; 32]).unwrap();
        let other_issuer = did_from_signing_key(&other, false);
        assert!(matches!(
            create_bearer_token(&signer, &other_issuer, "did:key:zSubject", 9001, 300).await,
            Err(crate::Error::Bearer(BearerError::Issuer))
        ));
    }
}
