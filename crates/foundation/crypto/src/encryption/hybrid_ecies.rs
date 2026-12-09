//! Versioned X-Wing envelopes for peer key delivery.
//!
//! X-Wing combines X25519 and ML-KEM-768 (FIPS 203) into one KEM whose shared
//! secret hashes both component secrets, so it is unknown to anyone who lacks
//! either; Vera uses the same construction. A requester advertises a fresh
//! X-Wing key per request. The responder encapsulates to it once per reply,
//! derives the reply's AES-256-GCM and HMAC-SHA256 keys from the shared secret,
//! and seals every released key block under them with the block's own
//! associated data.
//!
//! Wire values, each led by [`VERSION`]:
//! - requester key: `version ‖ X-Wing encapsulation key (1216)`;
//! - reply encapsulation: `version ‖ X-Wing ciphertext (1120)`;
//! - sealed block: `version ‖ nonce (12) ‖ AES-GCM ciphertext and tag ‖ HMAC (32)`.
//!
//! A value of another version or length, the version 1 format included, and a
//! version 2 key that is not a valid X-Wing key are refused with
//! [`Error::UnsupportedEnvelope`].

use std::cell::Cell;

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use hpke::kem::{Kem, XWingRejectNonContrib as XWing};
use hpke::{Deserializable, Serializable};
use rand::CryptoRng;
use sha2::Sha256;
use zeroize::Zeroizing;

use crate::encryption::aes::decrypt_aes;
use crate::error::{crypto_error, Error};
use crate::types::{AES_KEY_SIZE, AES_NONCE_SIZE, HMAC_KEY_SIZE, HMAC_SIZE};
use crate::Result;

/// The version byte that leads every value of the envelope.
pub const VERSION: u8 = 2;
const DOMAIN: &[u8] = b"DefraDB KMS hybrid envelope v2: X-Wing";
const XWING_KEY_SIZE: usize = 1216;
const XWING_CIPHERTEXT_SIZE: usize = 1120;
/// Bytes of a requester key on the wire: the version and the X-Wing key.
pub const PUBLIC_KEY_SIZE: usize = 1 + XWING_KEY_SIZE;
/// Bytes of a reply's encapsulation on the wire: the version and the ciphertext.
pub const ENCAPSULATION_SIZE: usize = 1 + XWING_CIPHERTEXT_SIZE;
/// Bytes a sealed block adds before the AES-GCM output and the HMAC: the version.
pub const ENVELOPE_OVERHEAD: usize = 1;
const AES_TAG_SIZE: usize = 16;
/// The shortest block [`ReplySealer::seal`] writes: an empty plaintext.
const MIN_SEALED_SIZE: usize = ENVELOPE_OVERHEAD + AES_NONCE_SIZE + AES_TAG_SIZE + HMAC_SIZE;
type RecordKeys = Zeroizing<[u8; AES_KEY_SIZE + HMAC_KEY_SIZE]>;

fn system_rng() -> rand::rand_core::UnwrapErr<rand::rngs::SysRng> {
    rand::rand_core::UnwrapErr(rand::rngs::SysRng)
}

/// The requester's X-Wing secret, retained only for the life of its request.
/// Its seed and the component secrets expanded from it are wiped on drop.
pub struct RequestKey {
    secret: <XWing as Kem>::PrivateKey,
    public_key: [u8; PUBLIC_KEY_SIZE],
}

impl RequestKey {
    /// A fresh key from the operating system's randomness.
    pub fn generate() -> Self {
        let (secret, _) = XWing::gen_keypair_with_rng(&mut system_rng());
        Self::from_secret(secret)
    }

    /// The key whose X-Wing seed is `seed`; vectors and tests build keys this way.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self::from_secret(
            <XWing as Kem>::PrivateKey::from_bytes(seed).expect("an X-Wing seed is any 32 bytes"),
        )
    }

    fn from_secret(secret: <XWing as Kem>::PrivateKey) -> Self {
        let mut public_key = [0; PUBLIC_KEY_SIZE];
        public_key[0] = VERSION;
        public_key[1..].copy_from_slice(&XWing::sk_to_pk(&secret).to_bytes());
        Self { secret, public_key }
    }

    /// The versioned encapsulation key the request advertises.
    pub fn public_key(&self) -> Vec<u8> {
        self.public_key.to_vec()
    }

    /// Decapsulates a reply's encapsulation, binding `context`.
    pub fn decapsulate(&self, encapsulation: &[u8], context: &[u8]) -> Result<ReplyOpener> {
        let ciphertext = versioned(encapsulation, ENCAPSULATION_SIZE)?;
        let encapped = <XWing as Kem>::EncappedKey::from_bytes(ciphertext)
            .map_err(|_| crypto_error("invalid X-Wing ciphertext"))?;
        let shared = XWing::decap(&self.secret, None, &encapped)
            .map_err(|_| crypto_error("hybrid envelope authentication failed"))?;
        Ok(ReplyOpener {
            keys: derive_keys(&shared.0, &self.public_key, encapsulation, context)?,
        })
    }
}

/// A validated requester key, encapsulated to once per reply.
pub struct Recipient {
    key: <XWing as Kem>::PublicKey,
    public_key: [u8; PUBLIC_KEY_SIZE],
}

impl Recipient {
    /// Refuses with [`Error::UnsupportedEnvelope`] any value that is not a
    /// version 2 X-Wing key, one of the right shape that fails validation too.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let key = <XWing as Kem>::PublicKey::from_bytes(versioned(bytes, PUBLIC_KEY_SIZE)?)
            .map_err(|_| Error::UnsupportedEnvelope)?;
        Ok(Self {
            key,
            public_key: bytes.try_into().expect("checked against PUBLIC_KEY_SIZE"),
        })
    }

    /// Encapsulates to the requester, binding `context`; returns the sealer for
    /// the reply's blocks and the versioned encapsulation to send with them.
    pub fn encapsulate(&self, context: &[u8]) -> Result<(ReplySealer, Vec<u8>)> {
        self.encapsulate_with_rng(context, &mut system_rng())
    }

    fn encapsulate_with_rng<R>(&self, context: &[u8], rng: &mut R) -> Result<(ReplySealer, Vec<u8>)>
    where
        R: CryptoRng,
    {
        let (shared, ciphertext) = XWing::encap_with_rng(&self.key, None, rng)
            .map_err(|_| crypto_error("X-Wing encapsulation failed"))?;
        let mut encapsulation = Vec::with_capacity(ENCAPSULATION_SIZE);
        encapsulation.push(VERSION);
        encapsulation.extend_from_slice(&ciphertext.to_bytes());
        let keys = derive_keys(&shared.0, &self.public_key, &encapsulation, context)?;
        Ok((
            ReplySealer {
                keys,
                sealed: Cell::new(0),
            },
            encapsulation,
        ))
    }
}

/// Seals the blocks of one reply under its encapsulation's keys.
pub struct ReplySealer {
    keys: RecordKeys,
    sealed: Cell<u64>,
}

impl ReplySealer {
    /// Seals `plaintext`, binding `aad`. Every block of a reply shares one
    /// AES key, so the nonce counts the blocks this sealer has sealed: it is
    /// distinct per block whatever the process-wide nonce source does.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Result<Vec<u8>> {
        let count = self.sealed.get();
        self.sealed.set(
            count
                .checked_add(1)
                .ok_or_else(|| crypto_error("hybrid envelope nonce exhausted"))?,
        );
        let mut nonce = [0; AES_NONCE_SIZE];
        nonce[AES_NONCE_SIZE - 8..].copy_from_slice(&count.to_be_bytes());
        let cipher = Aes256Gcm::new_from_slice(&self.keys[..AES_KEY_SIZE])
            .map_err(|_| crypto_error("invalid hybrid envelope AES key"))?;
        #[allow(deprecated)]
        let encrypted = cipher
            .encrypt(
                Nonce::from_slice(&nonce),
                Payload {
                    msg: plaintext,
                    aad,
                },
            )
            .map_err(|_| crypto_error("hybrid envelope encryption failed"))?;
        let mut envelope = Vec::with_capacity(MIN_SEALED_SIZE + plaintext.len());
        envelope.push(VERSION);
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&encrypted);
        let tag = record_mac(&self.keys, &envelope)?.finalize().into_bytes();
        envelope.extend_from_slice(&tag);
        Ok(envelope)
    }
}

/// Opens the blocks of one reply.
pub struct ReplyOpener {
    keys: RecordKeys,
}

impl ReplyOpener {
    /// Opens one sealed block, binding `aad`. The plaintext is wiped on drop.
    pub fn open(&self, envelope: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        if envelope.first() != Some(&VERSION) {
            return Err(Error::UnsupportedEnvelope);
        }
        if envelope.len() < MIN_SEALED_SIZE {
            return Err(crate::error::ciphertext_too_short());
        }
        let (authenticated, tag) = envelope.split_at(envelope.len() - HMAC_SIZE);
        record_mac(&self.keys, authenticated)?
            .verify_slice(tag)
            .map_err(|_| crypto_error("hybrid envelope authentication failed"))?;
        decrypt_aes(
            None,
            &authenticated[ENVELOPE_OVERHEAD..],
            &self.keys[..AES_KEY_SIZE],
            aad,
        )
        .map(Zeroizing::new)
    }
}

/// The body of a value led by [`VERSION`] with exactly `size` bytes in all.
fn versioned(value: &[u8], size: usize) -> Result<&[u8]> {
    match value {
        [VERSION, body @ ..] if value.len() == size => Ok(body),
        _ => Err(Error::UnsupportedEnvelope),
    }
}

/// HKDF-SHA256 over the X-Wing shared secret. Its info binds the versioned
/// requester key and encapsulation, both of fixed length, then the context.
fn derive_keys(
    shared_secret: &[u8],
    recipient: &[u8],
    encapsulation: &[u8],
    context: &[u8],
) -> Result<RecordKeys> {
    let mut keys = Zeroizing::new([0; AES_KEY_SIZE + HMAC_KEY_SIZE]);
    Hkdf::<Sha256>::new(Some(DOMAIN), shared_secret)
        .expand_multi_info(&[recipient, encapsulation, context], keys.as_mut())
        .map_err(|_| crypto_error("hybrid envelope key derivation failed"))?;
    Ok(keys)
}

fn record_mac(keys: &RecordKeys, authenticated: &[u8]) -> Result<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&keys[AES_KEY_SIZE..])
        .map_err(|_| crypto_error("invalid hybrid envelope HMAC key"))?;
    mac.update(authenticated);
    Ok(mac)
}

#[cfg(test)]
#[path = "hybrid_ecies_tests.rs"]
mod tests;
