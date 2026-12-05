use std::sync::Arc;

use identity::{FullIdentity, IdentityKeyType, RawIdentity};
use zeroize::Zeroizing;

use crate::config::Config;
use crate::error::{Error, Result};

pub(crate) const NODE_IDENTITY_KEY: &str = "node-identity-key";

pub(super) fn resolve(
    config: &Config,
    explicit: Option<Arc<RawIdentity>>,
) -> Result<Option<Arc<RawIdentity>>> {
    if explicit.is_some() {
        return Ok(explicit);
    }
    if config.keyring.disabled {
        return if config.development {
            generate(&config.datastore.default_key_type).map(|identity| Some(Arc::new(identity)))
        } else {
            Ok(None)
        };
    }

    let keyring = crate::commands::open_keyring(config)?;
    load_or_create(keyring.as_ref(), &config.datastore.default_key_type)
        .map(|identity| Some(Arc::new(identity)))
}

pub(crate) fn generate(key_type: &str) -> Result<RawIdentity> {
    let key_type = match key_type.parse::<IdentityKeyType>() {
        Ok(
            key_type @ (IdentityKeyType::Ed25519
            | IdentityKeyType::Secp256k1
            | IdentityKeyType::Secp256r1
            | IdentityKeyType::MlDsa65),
        ) => key_type,
        Ok(IdentityKeyType::Bls12381) | Ok(_) | Err(_) => {
            return Err(Error::InvalidConfig(
                "default-key-type must be ed25519, secp256k1, secp256r1, or mldsa65".into(),
            ));
        }
    };
    let key = crypto::generate_key(key_type.into())?;
    Ok(RawIdentity::from_identity_key_type(key_type, key.raw())?)
}

/// The identity as the keyring holds it: its key type, `:`, its private key.
pub(crate) fn encode(identity: &RawIdentity) -> Zeroizing<Vec<u8>> {
    let mut encoded = Zeroizing::new(format!("{}:", identity.identity_key_type()).into_bytes());
    encoded.extend_from_slice(identity.priv_key().raw());
    encoded
}

fn persist(keyring: &dyn keyring::Keyring, identity: &RawIdentity) -> Result<()> {
    keyring
        .set(NODE_IDENTITY_KEY, &encode(identity))
        .map_err(|error| Error::Keyring(error.to_string()))
}

fn load_or_create(keyring: &dyn keyring::Keyring, default_type: &str) -> Result<RawIdentity> {
    let encoded = match keyring.get(NODE_IDENTITY_KEY) {
        Ok(encoded) => encoded,
        Err(keyring::Error::NotFound(_)) => {
            let identity = generate(default_type)?;
            match keyring.create(NODE_IDENTITY_KEY, &encode(&identity)) {
                Ok(()) => return Ok(identity),
                // Another process (the wizard, another start) stored one
                // first: that one is the node's identity.
                Err(keyring::Error::AlreadyExists(_)) => keyring
                    .get(NODE_IDENTITY_KEY)
                    .map_err(|error| Error::Keyring(error.to_string()))?,
                Err(error) => return Err(Error::Keyring(error.to_string())),
            }
        }
        Err(error) => return Err(Error::Keyring(error.to_string())),
    };

    let identity = decode(&encoded)?;
    if is_legacy(&encoded) {
        persist(keyring, &identity)?;
    }
    Ok(identity)
}

/// Legacy Go identities are raw secp256k1 keys; their random bytes may contain ':'.
fn is_legacy(encoded: &[u8]) -> bool {
    encoded.len() == 32
}

/// The identity a stored `node-identity-key` holds: the one parser for it,
/// for start and for the wizard deciding whether a stored key can be kept.
pub(crate) fn decode(encoded: &[u8]) -> Result<RawIdentity> {
    let (key_type, key_bytes) = if is_legacy(encoded) {
        (IdentityKeyType::Secp256k1, encoded)
    } else {
        let separator = encoded
            .iter()
            .position(|byte| *byte == b':')
            .ok_or_else(|| {
                Error::InvalidIdentity("node-identity-key is missing its key type".into())
            })?;
        let key_type = std::str::from_utf8(&encoded[..separator])
            .ok()
            .and_then(|name| name.parse::<IdentityKeyType>().ok())
            .ok_or_else(|| Error::InvalidIdentity("invalid node-identity-key type".into()))?;
        (key_type, &encoded[separator + 1..])
    };
    RawIdentity::from_identity_key_type(key_type, key_bytes)
        .map_err(|_| Error::InvalidIdentity("invalid node-identity-key bytes".into()))
}

#[cfg(test)]
#[path = "../../../tests/start/node_identity.rs"]
mod tests;
