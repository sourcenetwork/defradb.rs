//! A hand-built `BLS_AUG_V1` token. Identity has no BLS12-381 signer, so
//! tests mint one here: the header, the domain separator and the augmented
//! signature `crypto::BlsPublicKey::verify` checks.

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;

use crate::IdentityClaims;

const DST: &[u8] = b"BLS_SIG_BLS12381G2_XMD:SHA-256_SSWU_RO_AUG_";

/// A BLS12-381 secret that can sign an identity token.
pub struct BlsKey {
    sk: blst::min_pk::SecretKey,
    pk: blst::min_pk::PublicKey,
}

impl BlsKey {
    pub fn from_ikm(ikm: &[u8; 32]) -> Self {
        let sk = blst::min_pk::SecretKey::key_gen(ikm, &[]).expect("32 bytes generate a BLS key");
        let pk = sk.sk_to_pk();
        Self { sk, pk }
    }

    /// Claims naming this key. `audience` is the token's `aud` when the
    /// verifier checks one.
    pub fn claims(&self, audience: Option<&str>) -> IdentityClaims {
        let pk_bytes = self.pk.to_bytes();
        let now = web_time::SystemTime::now()
            .duration_since(web_time::UNIX_EPOCH)
            .expect("the clock is after the epoch")
            .as_secs();
        IdentityClaims {
            sub: hex::encode(pk_bytes),
            iss: crypto::create_did_key(crypto::KeyType::Bls12381, &pk_bytes)
                .expect("a BLS public key has a did:key"),
            exp: now + 3600,
            nbf: now,
            iat: now,
            aud: audience.map(|audience| vec![audience.to_owned()]),
            authorized_account: None,
            key_type: "bls12381".to_owned(),
        }
    }

    /// Sign `claims` with this key, augmented with this key's public key.
    pub fn sign(&self, claims: &IdentityClaims) -> String {
        let header = URL_SAFE_NO_PAD.encode(br#"{"alg":"BLS_AUG_V1","typ":"JWT"}"#);
        let payload = URL_SAFE_NO_PAD.encode(serde_json::to_vec(claims).expect("claims serialize"));
        let signing_input = format!("{header}.{payload}");
        let signature = self
            .sk
            .sign(signing_input.as_bytes(), DST, &self.pk.to_bytes());
        format!(
            "{signing_input}.{}",
            URL_SAFE_NO_PAD.encode(signature.to_bytes())
        )
    }

    pub fn token(&self, audience: &str) -> String {
        self.sign(&self.claims(Some(audience)))
    }
}

/// A token signed by the `[42; 32]` test key for `audience`.
pub fn token(audience: &str) -> String {
    BlsKey::from_ikm(&[42; 32]).token(audience)
}

/// Flip two signature bytes. Verification must reject the result.
pub fn tamper(token: &str) -> String {
    let (input, signature) = token
        .rsplit_once('.')
        .expect("a token ends with its signature");
    let mut bytes = URL_SAFE_NO_PAD
        .decode(signature)
        .expect("the signature is base64");
    bytes[0] ^= 0xff;
    bytes[10] ^= 0xff;
    format!("{input}.{}", URL_SAFE_NO_PAD.encode(bytes))
}
