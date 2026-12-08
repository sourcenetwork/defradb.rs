//! X-Wing key pairs and the advertised form of an encapsulation key.

use hpke::kem::{Kem, XWingRejectNonContrib as XWing};
use hpke::{Deserializable, Serializable};
use rand::CryptoRng;

use super::{
    EnvelopeError, ADVERTISED_KEY_SIZE, CLASSICAL_KEY_SIZE, ENVELOPE_VERSION,
    XWING_ENCAPSULATION_KEY_SIZE,
};

/// A recipient's X-Wing secret. Its 32-byte seed, and the ML-KEM and X25519
/// secrets expanded from it, are wiped when it drops. It never leaves the
/// process: there is no way to serialize it.
pub struct XWingDecapsulationKey {
    pub(super) secret: <XWing as Kem>::PrivateKey,
    public: XWingEncapsulationKey,
}

impl std::fmt::Debug for XWingDecapsulationKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("XWingDecapsulationKey")
            .finish_non_exhaustive()
    }
}

impl XWingDecapsulationKey {
    /// A fresh key pair from the operating system's randomness.
    pub fn generate() -> Self {
        Self::generate_with_rng(&mut rand::rand_core::UnwrapErr(rand::rngs::SysRng))
    }

    /// A key pair from `rng`; tests and vectors pass a seeded generator.
    pub fn generate_with_rng<R>(rng: &mut R) -> Self
    where
        R: CryptoRng,
    {
        let (secret, public) = XWing::gen_keypair_with_rng(rng);
        Self {
            secret,
            public: XWingEncapsulationKey(public),
        }
    }

    /// The key pair whose X-Wing seed is `seed`, as the X-Wing draft expands
    /// it: SHAKE256 over the seed gives the ML-KEM-768 seed, then the X25519
    /// secret. Vectors and component tests build keys this way.
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        let secret =
            <XWing as Kem>::PrivateKey::from_bytes(seed).expect("an X-Wing seed is any 32 bytes");
        let public = XWingEncapsulationKey(XWing::sk_to_pk(&secret));
        Self { secret, public }
    }

    /// The encapsulation key a sender seals to.
    pub fn encapsulation_key(&self) -> &XWingEncapsulationKey {
        &self.public
    }
}

/// A recipient's X-Wing encapsulation key, its ML-KEM part checked as FIPS
/// 203 requires.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct XWingEncapsulationKey(pub(super) <XWing as Kem>::PublicKey);

impl XWingEncapsulationKey {
    /// The 1216 key bytes: the ML-KEM-768 key, then the X25519 key.
    pub fn to_bytes(&self) -> [u8; XWING_ENCAPSULATION_KEY_SIZE] {
        self.0.to_bytes().into()
    }

    /// The key as a recipient advertises it: the version, then the key.
    pub fn advertise(&self) -> Vec<u8> {
        let mut advertised = Vec::with_capacity(ADVERTISED_KEY_SIZE);
        advertised.push(ENVELOPE_VERSION);
        advertised.extend_from_slice(&self.to_bytes());
        advertised
    }

    /// Reads an advertised recipient key. Nothing advertised, a bare X25519
    /// key, another version and a key that is not a valid X-Wing key are each
    /// refused with their own reason.
    pub fn from_advertised(advertised: &[u8]) -> Result<Self, EnvelopeError> {
        match advertised {
            [] => Err(EnvelopeError::MissingRecipientKey),
            _ if advertised.len() == CLASSICAL_KEY_SIZE => {
                Err(EnvelopeError::ClassicalRecipientKey)
            }
            [version, ..] if *version != ENVELOPE_VERSION => {
                Err(EnvelopeError::UnsupportedVersion(*version))
            }
            [_, key @ ..] => <XWing as Kem>::PublicKey::from_bytes(key)
                .map(Self)
                .map_err(|_| EnvelopeError::InvalidRecipientKey),
        }
    }
}
