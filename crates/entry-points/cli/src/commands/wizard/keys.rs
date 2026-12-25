//! Generates keys into the keyring, or checks and adds keys the user pasted as hex.

use crypto::Key;
use identity::{IdentityKeyType, RawIdentity};
use keyring::{
    Keyring, ENCRYPTION_KEY, PEER_KEY, PEER_ML_DSA_KEY, PREVIOUS_ENCRYPTION_KEYS,
    SEARCHABLE_ENCRYPTION_KEY,
};
use zeroize::Zeroizing;

use super::step::{Held, KeyKind};
use crate::commands::keyring_cmd::delete_if_present;
use crate::commands::start::at_rest_key::{aes_key, previous_keys};
use crate::commands::start::node_identity::{self, NODE_IDENTITY_KEY};
use crate::commands::start::p2p::{ml_dsa_seed, peer_seed};
use crate::error::{Error, Result};

/// The key type of an identity the wizard generates, as Go's wizard does.
const GENERATED_IDENTITY_KEY_TYPE: &str = "secp256k1";

const AES_256_KEY_LEN: usize = 32;

/// The name `kind` is stored under in the keyring.
pub(crate) fn name(kind: KeyKind) -> &'static str {
    match kind {
        KeyKind::Identity => NODE_IDENTITY_KEY,
        KeyKind::Peer => PEER_KEY,
        KeyKind::Encryption => ENCRYPTION_KEY,
        KeyKind::SearchableEncryption => SEARCHABLE_ENCRYPTION_KEY,
    }
}

/// What a write does when the keyring already holds the key.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Existing {
    /// Leave the stored key alone and fail: the default for any write.
    Refuse,
    /// Overwrite it: only after the user chose to, warned what it costs.
    Replace,
}

/// The keys stored beside `kind` that `start` loads with it: the at-rest
/// keys a rotation retired, which still open the files they sealed, and the
/// peer key's ML-DSA-65 half.
fn companions(kind: KeyKind) -> &'static [&'static str] {
    match kind {
        KeyKind::Encryption => &[PREVIOUS_ENCRYPTION_KEYS],
        KeyKind::Peer => &[PEER_ML_DSA_KEY],
        _ => &[],
    }
}

/// Whether `bytes`, stored under `name`, is a key `start` accepts: checked
/// with the parser `start` loads it with, so a key the wizard keeps is one
/// the node starts with.
fn parses(name: &str, bytes: &[u8]) -> bool {
    match name {
        NODE_IDENTITY_KEY => node_identity::decode(bytes).is_ok(),
        PEER_KEY => peer_seed(bytes).is_ok(),
        PEER_ML_DSA_KEY => ml_dsa_seed(bytes).is_ok(),
        ENCRYPTION_KEY | SEARCHABLE_ENCRYPTION_KEY => aes_key(name, bytes).is_ok(),
        PREVIOUS_ENCRYPTION_KEYS => previous_keys(name, bytes).is_ok(),
        _ => true,
    }
}

/// What `keyring` holds under `name`, `None` if nothing. Looked up by name,
/// because an OS keychain cannot list its keys.
fn read(keyring: &dyn Keyring, name: &str) -> Result<Option<Held>> {
    match keyring.get(name) {
        Ok(bytes) if parses(name, &bytes) => Ok(Some(Held::Usable)),
        Ok(_) => Ok(Some(Held::Malformed)),
        Err(keyring::Error::NotFound(_)) => Ok(None),
        Err(keyring::Error::Decryption(_)) => Ok(Some(Held::Unreadable)),
        Err(error) => Err(Error::Keyring(error.to_string())),
    }
}

/// Whether `keyring` holds `kind`, usable or not.
fn lookup(keyring: &dyn Keyring, kind: KeyKind) -> Result<bool> {
    read(keyring, name(kind)).map(|held| held.is_some())
}

/// What `keyring` holds as `kind` and the keys `start` loads with it: `None`
/// if none of them, else the worst of those it holds. An unreadable or
/// malformed retired at-rest key fails `start` as a current one does.
pub(super) fn inspect(keyring: &dyn Keyring, kind: KeyKind) -> Result<Option<Held>> {
    let mut found: Option<Held> = None;
    for name in std::iter::once(name(kind)).chain(companions(kind).iter().copied()) {
        if let Some(held) = read(keyring, name)? {
            found = Some(found.map_or(held, |seen| seen.max(held)));
        }
    }
    Ok(found)
}

/// Fails if writing `kind` would overwrite a stored key that `existing` does
/// not allow replacing, readable or not: a check before a batch of writes,
/// each of which refuses again in the step that writes.
pub(super) fn ensure_writable(
    keyring: &dyn Keyring,
    kind: KeyKind,
    existing: Existing,
) -> Result<()> {
    if existing == Existing::Refuse && lookup(keyring, kind)? {
        return Err(Error::KeyExists(kind.label()));
    }
    Ok(())
}

/// Writes `key` as `kind`. Under `Refuse` the keyring creates it only if the
/// name is free, in the same step as the write, so a key another process (a
/// node starting) stored since any earlier check is never replaced. Under
/// `Replace` the keys stored with it that this secret cannot read go too, and
/// so does the ML-DSA-65 half of a replaced peer key: `start` pairs the new
/// key with a seed of its own.
fn store(keyring: &dyn Keyring, kind: KeyKind, key: &[u8], existing: Existing) -> Result<()> {
    if existing == Existing::Replace && kind == KeyKind::Peer {
        delete_if_present(keyring, PEER_ML_DSA_KEY)?;
    }
    let stored = match existing {
        Existing::Refuse => keyring.create(name(kind), key),
        Existing::Replace => keyring.set(name(kind), key),
    };
    stored.map_err(|error| match error {
        keyring::Error::AlreadyExists(_) => Error::KeyExists(kind.label()),
        error => Error::Keyring(error.to_string()),
    })?;
    if existing == Existing::Replace {
        remove_unusable_names(keyring, companions(kind))?;
    }
    Ok(())
}

fn decode(hex_key: &str) -> Result<Zeroizing<Vec<u8>>> {
    hex::decode(hex_key.trim())
        .map(Zeroizing::new)
        .map_err(|error| Error::InvalidHexKey(hex_reason(error)))
}

/// Why `hex::decode` refused a key, without the refused character: hex's own
/// message quotes it, and it is part of a secret.
fn hex_reason(error: hex::FromHexError) -> String {
    match error {
        hex::FromHexError::InvalidHexCharacter { index, .. } => {
            format!("not a hex character at position {index}")
        }
        hex::FromHexError::OddLength => "odd number of hex digits".to_owned(),
        hex::FromHexError::InvalidStringLength => "wrong number of hex digits".to_owned(),
    }
}

/// The identity `hex_key` holds, if it is a valid key of `key_type`.
pub(crate) fn check_identity(key_type: IdentityKeyType, hex_key: &str) -> Result<RawIdentity> {
    let bytes = decode(hex_key)?;
    RawIdentity::from_identity_key_type(key_type, &bytes).map_err(|error| {
        Error::InvalidIdentity(format!("invalid {key_type} identity key: {error}"))
    })
}

/// The bytes of `hex_key`, if they are hex of the length a `kind` key has.
/// An identity key's length depends on its type: see `check_identity`.
pub(crate) fn check(kind: KeyKind, hex_key: &str) -> Result<Zeroizing<Vec<u8>>> {
    let bytes = decode(hex_key)?;
    match kind {
        // The parser `start` loads the peer key with, so a key added here is
        // one the node accepts.
        KeyKind::Peer => peer_seed(&bytes).map(|_| bytes),
        KeyKind::Encryption | KeyKind::SearchableEncryption if bytes.len() != AES_256_KEY_LEN => {
            Err(Error::InvalidAes256KeyLength(bytes.len()))
        }
        _ => Ok(bytes),
    }
}

pub(super) fn add_identity(
    keyring: &dyn Keyring,
    key_type: IdentityKeyType,
    hex_key: &str,
    existing: Existing,
) -> Result<()> {
    let identity = check_identity(key_type, hex_key)?;
    store(
        keyring,
        KeyKind::Identity,
        &node_identity::encode(&identity),
        existing,
    )
}

pub(super) fn add(
    keyring: &dyn Keyring,
    kind: KeyKind,
    hex_key: &str,
    existing: Existing,
) -> Result<()> {
    let key = check(kind, hex_key)?;
    store(keyring, kind, &key, existing)
}

pub(super) fn generate(keyring: &dyn Keyring, kind: KeyKind, existing: Existing) -> Result<()> {
    let key = match kind {
        KeyKind::Identity => {
            node_identity::encode(&node_identity::generate(GENERATED_IDENTITY_KEY_TYPE)?)
        }
        KeyKind::Peer => Zeroizing::new(crypto::generate_ed25519()?.raw().to_vec()),
        KeyKind::Encryption | KeyKind::SearchableEncryption => {
            Zeroizing::new(crypto::generate_aes256()?)
        }
    };
    store(keyring, kind, &key, existing)
}

/// Removes `kind`, and each key stored with it, if the keyring holds it but
/// `start` could not use it: a key written with another secret, or one that
/// does not parse, either of which would make `start` fail. The keyring
/// decides on the unreadable version it removes, so a readable key stored
/// since the wizard looked stays; a malformed key is read again just before
/// it goes.
pub(super) fn remove_unusable(keyring: &dyn Keyring, kind: KeyKind) -> Result<()> {
    remove_unusable_names(keyring, &[name(kind)])?;
    remove_unusable_names(keyring, companions(kind))
}

fn remove_unusable_names(keyring: &dyn Keyring, names: &[&str]) -> Result<()> {
    let failed = |error: keyring::Error| Error::Keyring(error.to_string());
    for name in names {
        keyring.delete_unreadable(name).map_err(failed)?;
        if read(keyring, name)? == Some(Held::Malformed) {
            match keyring.delete(name) {
                Ok(()) | Err(keyring::Error::NotFound(_)) => {}
                Err(error) => return Err(failed(error)),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "../../../tests/wizard/keys.rs"]
mod tests;
