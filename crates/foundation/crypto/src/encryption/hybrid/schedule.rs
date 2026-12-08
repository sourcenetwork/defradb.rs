//! Encapsulation, the key schedule, and sealing under the derived keys.

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use hpke::kem::{Kem, XWingRejectNonContrib as XWing};
use hpke::{Deserializable, Serializable};
use rand::CryptoRng;
use sha2::Sha256;
use zeroize::Zeroizing;

use super::{
    EnvelopeError, XWingDecapsulationKey, XWingEncapsulationKey, CLASSICAL_KEY_SIZE,
    ENCAPSULATION_SIZE, ENVELOPE_VERSION, SEALED_OVERHEAD,
};
use crate::types::{AES_KEY_SIZE, AES_NONCE_SIZE, HMAC_KEY_SIZE, HMAC_SIZE};

/// The HKDF salt: names the construction, so its keys are never another's.
const SCHEDULE_SALT: &[u8] =
    b"defradb key envelope v2: X-Wing, HKDF-SHA256, AES-256-GCM, HMAC-SHA256";

/// The AES and HMAC keys of one exchange, wiped when dropped.
pub(super) struct Keys(Zeroizing<[u8; AES_KEY_SIZE + HMAC_KEY_SIZE]>);

impl Keys {
    /// HKDF-SHA256 from the X-Wing shared secret, its info binding the
    /// version, the encapsulation key, the whole X-Wing ciphertext and the
    /// caller's context.
    pub(super) fn derive(
        shared_secret: &[u8],
        recipient: &XWingEncapsulationKey,
        encapsulation: &[u8],
        context: &[u8],
    ) -> Self {
        let mut info = Vec::with_capacity(1 + 1216 + encapsulation.len() + context.len());
        info.push(ENVELOPE_VERSION);
        info.extend_from_slice(&recipient.to_bytes());
        info.extend_from_slice(encapsulation);
        info.extend_from_slice(context);
        let mut keys = Zeroizing::new([0u8; AES_KEY_SIZE + HMAC_KEY_SIZE]);
        Hkdf::<Sha256>::new(Some(SCHEDULE_SALT), shared_secret)
            .expand(&info, keys.as_mut())
            .expect("64 bytes is within HKDF-SHA256's output limit");
        Self(keys)
    }

    fn aes(&self) -> Aes256Gcm {
        Aes256Gcm::new_from_slice(&self.0[..AES_KEY_SIZE]).expect("a 32-byte AES-256 key")
    }

    fn mac(&self) -> Hmac<Sha256> {
        <Hmac<Sha256> as Mac>::new_from_slice(&self.0[AES_KEY_SIZE..])
            .expect("HMAC takes a key of any length")
    }
}

/// The sender's side of one exchange: seals payloads for the recipient whose
/// key it encapsulated to.
pub struct EnvelopeSealer {
    keys: Keys,
}

impl EnvelopeSealer {
    /// Encapsulates to `recipient` with the operating system's randomness,
    /// binding `context`; returns the sealer and the encapsulation to send.
    pub fn encapsulate(
        recipient: &XWingEncapsulationKey,
        context: &[u8],
    ) -> (Self, [u8; ENCAPSULATION_SIZE]) {
        Self::encapsulate_with_rng(
            recipient,
            context,
            &mut rand::rand_core::UnwrapErr(rand::rngs::SysRng),
        )
    }

    /// [`encapsulate`](Self::encapsulate) with `rng`; vectors pass a seeded generator.
    pub fn encapsulate_with_rng<R>(
        recipient: &XWingEncapsulationKey,
        context: &[u8],
        rng: &mut R,
    ) -> (Self, [u8; ENCAPSULATION_SIZE])
    where
        R: CryptoRng,
    {
        let (shared, ciphertext) = XWing::encap_with_rng(&recipient.0, None, rng)
            .expect("X-Wing encapsulation to a valid key cannot fail");
        let ciphertext: [u8; ENCAPSULATION_SIZE - 1] = ciphertext.to_bytes().into();
        let keys = Keys::derive(&shared.0, recipient, &ciphertext, context);
        let mut encapsulation = [0u8; ENCAPSULATION_SIZE];
        encapsulation[0] = ENVELOPE_VERSION;
        encapsulation[1..].copy_from_slice(&ciphertext);
        (Self { keys }, encapsulation)
    }

    /// Seals `plaintext`, binding `aad`, under a fresh random nonce.
    pub fn seal(&self, plaintext: &[u8], aad: &[u8]) -> Vec<u8> {
        self.seal_with_rng(
            plaintext,
            aad,
            &mut rand::rand_core::UnwrapErr(rand::rngs::SysRng),
        )
    }

    /// [`seal`](Self::seal) with the nonce drawn from `rng`.
    pub fn seal_with_rng<R>(&self, plaintext: &[u8], aad: &[u8], rng: &mut R) -> Vec<u8>
    where
        R: CryptoRng,
    {
        let mut nonce = [0u8; AES_NONCE_SIZE];
        rng.fill_bytes(&mut nonce);
        let sealed = self
            .keys
            .aes()
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: plaintext,
                    aad: &gcm_aad(aad),
                },
            )
            .expect("AES-GCM encrypts any payload this small");
        let mut envelope = Vec::with_capacity(plaintext.len() + SEALED_OVERHEAD);
        envelope.push(ENVELOPE_VERSION);
        envelope.extend_from_slice(&nonce);
        envelope.extend_from_slice(&sealed);
        let mut mac = self.keys.mac();
        mac.update(&envelope);
        envelope.extend_from_slice(&mac.finalize().into_bytes());
        envelope
    }
}

/// The recipient's side of one exchange: opens what the sender sealed.
pub struct EnvelopeOpener {
    pub(super) keys: Keys,
}

impl EnvelopeOpener {
    /// Decapsulates `encapsulation` with `recipient`, binding `context`.
    pub fn decapsulate(
        recipient: &XWingDecapsulationKey,
        encapsulation: &[u8],
        context: &[u8],
    ) -> Result<Self, EnvelopeError> {
        let ciphertext = match encapsulation {
            [] => return Err(EnvelopeError::MissingEncapsulation),
            _ if encapsulation.len() == CLASSICAL_KEY_SIZE => {
                return Err(EnvelopeError::ClassicalEnvelope)
            }
            [version, ..] if *version != ENVELOPE_VERSION => {
                return Err(EnvelopeError::UnsupportedVersion(*version))
            }
            [_, ciphertext @ ..] if ciphertext.len() == ENCAPSULATION_SIZE - 1 => ciphertext,
            _ => return Err(EnvelopeError::InvalidEncapsulation),
        };
        let encapped = <XWing as Kem>::EncappedKey::from_bytes(ciphertext)
            .map_err(|_| EnvelopeError::InvalidEncapsulation)?;
        let shared = XWing::decap(&recipient.secret, None, &encapped)
            .map_err(|_| EnvelopeError::Authentication)?;
        Ok(Self {
            keys: Keys::derive(
                &shared.0,
                recipient.encapsulation_key(),
                ciphertext,
                context,
            ),
        })
    }

    /// Opens one sealed payload, binding `aad`. The plaintext is wiped when dropped.
    pub fn open(&self, envelope: &[u8], aad: &[u8]) -> Result<Zeroizing<Vec<u8>>, EnvelopeError> {
        match envelope.first() {
            Some(&ENVELOPE_VERSION) => {}
            Some(&version) => return Err(EnvelopeError::UnsupportedVersion(version)),
            None => return Err(EnvelopeError::Truncated),
        }
        if envelope.len() < SEALED_OVERHEAD {
            return Err(EnvelopeError::Truncated);
        }
        let (authenticated, tag) = envelope.split_at(envelope.len() - HMAC_SIZE);
        let mut mac = self.keys.mac();
        mac.update(authenticated);
        mac.verify_slice(tag)
            .map_err(|_| EnvelopeError::Authentication)?;
        let (nonce, sealed) = authenticated[1..].split_at(AES_NONCE_SIZE);
        let nonce: [u8; AES_NONCE_SIZE] = nonce.try_into().expect("split at the nonce size");
        self.keys
            .aes()
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: sealed,
                    aad: &gcm_aad(aad),
                },
            )
            .map(Zeroizing::new)
            .map_err(|_| EnvelopeError::Authentication)
    }
}

/// The AES-GCM associated data: the version, then the caller's.
fn gcm_aad(aad: &[u8]) -> Vec<u8> {
    let mut bound = Vec::with_capacity(1 + aad.len());
    bound.push(ENVELOPE_VERSION);
    bound.extend_from_slice(aad);
    bound
}
