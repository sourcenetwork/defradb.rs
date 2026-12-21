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
    /// Only ML-DSA-65 identities are candidates, since only their tokens
    /// carry a key reference, and each candidate is hashed in place.
    fn resolve(&self, key_reference: &str) -> Option<ResolvedKey> {
        let (_, public_key) =
            defra_core::signing::find_configured_public_key(|key_type, public_key| {
                key_type == SigningKeyType::MlDsa65
                    && crate::key_reference(IdentityKeyType::MlDsa65, public_key) == key_reference
            })?;
        Some(ResolvedKey {
            key_type: IdentityKeyType::MlDsa65,
            public_key,
        })
    }
}
