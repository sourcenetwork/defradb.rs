//! Compact key references used by bearer tokens and the resolver they call.

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use defra_core::signing::SigningKeyType;
use defra_core::thread_bounds::MaybeSendSync;
use sha2::{Digest, Sha256};

use crate::IdentityKeyType;

const KEY_REF_DOMAIN: &[u8] = b"defradb identity key reference v1";
const KEY_REF_PREFIX: &str = "sha256:";

/// A public key resolved from a bearer token key reference.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedKey {
    pub key_type: IdentityKeyType,
    pub public_key: Vec<u8>,
}

/// Resolves a compact key reference to the public key it names.
pub trait KeyResolver: MaybeSendSync {
    fn resolve(&self, key_reference: &str) -> Option<ResolvedKey>;
}

/// The public key reference a bearer token carries in place of the full key.
pub fn key_reference(key_type: IdentityKeyType, public_key: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(KEY_REF_DOMAIN);
    hasher.update([0]);
    hasher.update(key_type.to_string().as_bytes());
    hasher.update([0]);
    hasher.update(public_key);
    format!(
        "{KEY_REF_PREFIX}{}",
        URL_SAFE_NO_PAD.encode(hasher.finalize())
    )
}

/// Whether `key_reference` has the exact shape this crate writes.
pub(crate) fn is_key_reference(key_reference: &str) -> bool {
    key_reference
        .strip_prefix(KEY_REF_PREFIX)
        .is_some_and(|digest| {
            URL_SAFE_NO_PAD
                .decode(digest)
                .is_ok_and(|bytes| bytes.len() == 32)
        })
}

/// The process's configured signing identities, as a key resolver.
#[derive(Debug, Clone, Copy, Default)]
pub struct ConfiguredKeys;

impl KeyResolver for ConfiguredKeys {
    fn resolve(&self, key_reference: &str) -> Option<ResolvedKey> {
        defra_core::signing::configured_public_keys()
            .into_iter()
            .find_map(|(key_type, public_key)| {
                let key_type = identity_key_type(key_type)?;
                (crate::key_reference(key_type, &public_key) == key_reference).then_some(
                    ResolvedKey {
                        key_type,
                        public_key,
                    },
                )
            })
    }
}

fn identity_key_type(key_type: SigningKeyType) -> Option<IdentityKeyType> {
    match key_type {
        SigningKeyType::Ed25519 => Some(IdentityKeyType::Ed25519),
        SigningKeyType::Secp256k1 => Some(IdentityKeyType::Secp256k1),
        SigningKeyType::Secp256r1 => Some(IdentityKeyType::Secp256r1),
        SigningKeyType::BlsAugV1 => Some(IdentityKeyType::Bls12381),
        SigningKeyType::MlDsa65 => Some(IdentityKeyType::MlDsa65),
        _ => None,
    }
}
