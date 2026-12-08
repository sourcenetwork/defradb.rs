//! The hybrid envelope: round trip, vector, both halves required, tampering,
//! refused keys and versions.

use std::convert::Infallible;

use ml_kem::kem::Decapsulate;
use rand::rand_core::{TryCryptoRng, TryRng};
use sha2::Digest;
use sha3::Sha3_256;
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use x25519_dalek::{PublicKey, StaticSecret};

use super::schedule::Keys;
use super::*;

/// A repeatable byte stream: SHA-256 of a label and a block counter. It
/// depends on no generator's algorithm, so the vector below stays fixed.
struct Stream {
    label: &'static [u8],
    block: u64,
    buffered: Vec<u8>,
}

impl Stream {
    fn new(label: &'static [u8]) -> Self {
        Self {
            label,
            block: 0,
            buffered: Vec::new(),
        }
    }
}

impl TryRng for Stream {
    type Error = Infallible;

    fn try_next_u32(&mut self) -> Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, destination: &mut [u8]) -> Result<(), Infallible> {
        for byte in destination {
            if self.buffered.is_empty() {
                let mut hasher = sha2::Sha256::new();
                Digest::update(&mut hasher, self.label);
                Digest::update(&mut hasher, self.block.to_le_bytes());
                self.buffered = hasher.finalize().to_vec();
                self.block += 1;
            }
            *byte = self.buffered.remove(0);
        }
        Ok(())
    }
}

impl TryCryptoRng for Stream {}

const SEED: [u8; 32] = [7; 32];
const CONTEXT: &[u8] = b"requester key and responder peer";
const AAD: &[u8] = b"cid of the encryption block";
const PLAINTEXT: &[u8] = b"the encryption block's bytes";

fn exchange(recipient: &XWingDecapsulationKey) -> (EnvelopeSealer, [u8; ENCAPSULATION_SIZE]) {
    EnvelopeSealer::encapsulate(recipient.encapsulation_key(), CONTEXT)
}

#[test]
fn a_sealed_payload_opens_for_its_recipient() {
    let recipient = XWingDecapsulationKey::generate();
    let (sealer, encapsulation) = exchange(&recipient);
    let envelope = sealer.seal(PLAINTEXT, AAD);
    assert_eq!(envelope.len(), PLAINTEXT.len() + SEALED_OVERHEAD);
    assert_eq!(envelope[0], ENVELOPE_VERSION);
    assert_eq!(encapsulation.len(), ENCAPSULATION_SIZE);
    let opener = EnvelopeOpener::decapsulate(&recipient, &encapsulation, CONTEXT).unwrap();
    assert_eq!(opener.open(&envelope, AAD).unwrap().as_slice(), PLAINTEXT);
    // One exchange seals many payloads, each under its own nonce.
    let second = sealer.seal(PLAINTEXT, b"another cid");
    assert_ne!(second[1..13], envelope[1..13]);
    assert_eq!(
        opener.open(&second, b"another cid").unwrap().as_slice(),
        PLAINTEXT
    );
}

#[test]
fn the_vector_is_repeatable() {
    let digest = || {
        let recipient = XWingDecapsulationKey::from_seed(&SEED);
        let (sealer, encapsulation) = EnvelopeSealer::encapsulate_with_rng(
            recipient.encapsulation_key(),
            CONTEXT,
            &mut Stream::new(b"encapsulation"),
        );
        let envelope = sealer.seal_with_rng(PLAINTEXT, AAD, &mut Stream::new(b"nonce"));
        let opener = EnvelopeOpener::decapsulate(&recipient, &encapsulation, CONTEXT).unwrap();
        assert_eq!(opener.open(&envelope, AAD).unwrap().as_slice(), PLAINTEXT);
        let mut hasher = sha2::Sha256::new();
        Digest::update(&mut hasher, recipient.encapsulation_key().advertise());
        Digest::update(&mut hasher, encapsulation);
        Digest::update(&mut hasher, &envelope);
        hex::encode(hasher.finalize())
    };
    assert_eq!(digest(), digest());
    assert_eq!(digest(), VECTOR);
}

/// SHA-256 over the advertised key, the encapsulation and the sealed payload
/// of [`the_vector_is_repeatable`].
const VECTOR: &str = "ab6372e7630329e1f74d5427548763a0fd779148dc3ef844c945613bfb9ffd9d";

/// The component secrets the X-Wing draft expands from a seed: the ML-KEM-768
/// decapsulation key, then the X25519 secret.
fn components(seed: &[u8; 32]) -> (ml_kem::DecapsulationKey<ml_kem::MlKem768>, StaticSecret) {
    let mut shake = Shake256::default();
    shake.update(seed);
    let mut reader = shake.finalize_xof();
    let mut ml_kem_seed = [0u8; 64];
    reader.read(&mut ml_kem_seed);
    let mut x25519 = [0u8; 32];
    reader.read(&mut x25519);
    (
        ml_kem::DecapsulationKey::from_seed(ml_kem_seed.into()),
        StaticSecret::from(x25519),
    )
}

/// X-Wing's combiner over the component shares an attacker computed.
fn combine(ml_kem: &[u8], x25519: &[u8], ciphertext_x: &[u8], public_x: &[u8]) -> [u8; 32] {
    let mut hasher = <Sha3_256 as sha3::Digest>::new();
    for part in [
        ml_kem,
        x25519,
        ciphertext_x,
        public_x,
        br"\.//^\".as_slice(),
    ] {
        sha3::Digest::update(&mut hasher, part);
    }
    sha3::Digest::finalize(hasher).into()
}

/// Opens with the keys a candidate X-Wing shared secret yields.
fn opens_with(
    shared: &[u8; 32],
    recipient: &XWingDecapsulationKey,
    encapsulation: &[u8],
    envelope: &[u8],
) -> bool {
    EnvelopeOpener {
        keys: Keys::derive(
            shared,
            recipient.encapsulation_key(),
            &encapsulation[1..],
            CONTEXT,
        ),
    }
    .open(envelope, AAD)
    .is_ok()
}

#[test]
fn one_component_secret_alone_opens_nothing() {
    let recipient = XWingDecapsulationKey::from_seed(&SEED);
    let (sealer, encapsulation) = exchange(&recipient);
    let envelope = sealer.seal(PLAINTEXT, AAD);
    let ciphertext = &encapsulation[1..];
    let (ciphertext_m, ciphertext_x) = ciphertext.split_at(1088);
    let public_x = &recipient.encapsulation_key().to_bytes()[1184..];
    let (ml_kem, x25519) = components(&SEED);
    let ciphertext_m = ml_kem::Ciphertext::<ml_kem::MlKem768>::try_from(ciphertext_m).unwrap();
    let ciphertext_x_key = PublicKey::from(<[u8; 32]>::try_from(ciphertext_x).unwrap());
    let share_m = ml_kem.decapsulate(&ciphertext_m);
    let share_x = x25519.diffie_hellman(&ciphertext_x_key);

    // Both secrets: the combiner gives the shared secret, and it opens.
    let both = combine(&share_m, share_x.as_bytes(), ciphertext_x, public_x);
    assert!(opens_with(&both, &recipient, &encapsulation, &envelope));

    // The X25519 secret, with the ML-KEM share another key decapsulates to.
    let (other_ml_kem, other_x25519) = components(&[8; 32]);
    let guessed_m = other_ml_kem.decapsulate(&ciphertext_m);
    let x25519_only = combine(&guessed_m, share_x.as_bytes(), ciphertext_x, public_x);
    assert!(!opens_with(
        &x25519_only,
        &recipient,
        &encapsulation,
        &envelope
    ));

    // The ML-KEM secret, with the X25519 share another secret computes.
    let guessed_x = other_x25519.diffie_hellman(&ciphertext_x_key);
    let ml_kem_only = combine(&share_m, guessed_x.as_bytes(), ciphertext_x, public_x);
    assert!(!opens_with(
        &ml_kem_only,
        &recipient,
        &encapsulation,
        &envelope
    ));

    // The X25519 share alone, as the classical envelope used it.
    let classical = <[u8; 32]>::try_from(share_x.as_bytes().as_slice()).unwrap();
    assert!(!opens_with(
        &classical,
        &recipient,
        &encapsulation,
        &envelope
    ));
}

#[test]
fn a_changed_payload_aad_or_context_fails_authentication() {
    let recipient = XWingDecapsulationKey::generate();
    let (sealer, encapsulation) = exchange(&recipient);
    let envelope = sealer.seal(PLAINTEXT, AAD);
    let opener = EnvelopeOpener::decapsulate(&recipient, &encapsulation, CONTEXT).unwrap();
    for index in [1, 13, envelope.len() - 33, envelope.len() - 1] {
        let mut tampered = envelope.clone();
        tampered[index] ^= 1;
        assert_eq!(
            opener.open(&tampered, AAD).unwrap_err(),
            EnvelopeError::Authentication
        );
    }
    assert_eq!(
        opener.open(&envelope, b"another cid").unwrap_err(),
        EnvelopeError::Authentication
    );
    let other_context = EnvelopeOpener::decapsulate(&recipient, &encapsulation, b"other").unwrap();
    assert_eq!(
        other_context.open(&envelope, AAD).unwrap_err(),
        EnvelopeError::Authentication
    );
    // A changed ML-KEM ciphertext decapsulates to another secret (implicit
    // rejection); a changed X25519 share too. Neither opens the payload.
    for index in [1, ENCAPSULATION_SIZE - 1] {
        let mut tampered = encapsulation;
        tampered[index] ^= 1;
        let opener = EnvelopeOpener::decapsulate(&recipient, &tampered, CONTEXT).unwrap();
        assert_eq!(
            opener.open(&envelope, AAD).unwrap_err(),
            EnvelopeError::Authentication
        );
    }
    let other = XWingDecapsulationKey::generate();
    let wrong_recipient = EnvelopeOpener::decapsulate(&other, &encapsulation, CONTEXT).unwrap();
    assert_eq!(
        wrong_recipient.open(&envelope, AAD).unwrap_err(),
        EnvelopeError::Authentication
    );
}

#[test]
fn a_non_contributory_x25519_share_is_refused() {
    let recipient = XWingDecapsulationKey::generate();
    let (_, mut encapsulation) = exchange(&recipient);
    // The identity point gives an all-zero X25519 secret.
    encapsulation[ENCAPSULATION_SIZE - 32..].fill(0);
    assert_eq!(
        EnvelopeOpener::decapsulate(&recipient, &encapsulation, CONTEXT).err(),
        Some(EnvelopeError::Authentication)
    );
}

#[test]
fn advertised_keys_are_refused_by_reason() {
    let recipient = XWingDecapsulationKey::generate();
    let advertised = recipient.encapsulation_key().advertise();
    assert_eq!(advertised.len(), ADVERTISED_KEY_SIZE);
    assert_eq!(advertised[0], ENVELOPE_VERSION);
    assert_eq!(
        &XWingEncapsulationKey::from_advertised(&advertised).unwrap(),
        recipient.encapsulation_key()
    );
    let refused = |bytes: &[u8]| XWingEncapsulationKey::from_advertised(bytes).unwrap_err();
    assert_eq!(refused(&[]), EnvelopeError::MissingRecipientKey);
    assert_eq!(refused(&[9; 32]), EnvelopeError::ClassicalRecipientKey);
    let mut other_version = advertised.clone();
    other_version[0] = 3;
    assert_eq!(
        refused(&other_version),
        EnvelopeError::UnsupportedVersion(3)
    );
    other_version[0] = 1;
    assert_eq!(
        refused(&other_version),
        EnvelopeError::UnsupportedVersion(1)
    );
    assert_eq!(
        refused(&advertised[..advertised.len() - 1]),
        EnvelopeError::InvalidRecipientKey
    );
    // An ML-KEM coefficient of 0xfff is past the modulus FIPS 203 checks.
    let mut out_of_range = advertised;
    out_of_range[1] = 0xff;
    out_of_range[2] |= 0x0f;
    assert_eq!(refused(&out_of_range), EnvelopeError::InvalidRecipientKey);
}

#[test]
fn encapsulations_and_payloads_are_refused_by_version() {
    let recipient = XWingDecapsulationKey::generate();
    let (sealer, encapsulation) = exchange(&recipient);
    let decapsulated = |bytes: &[u8]| EnvelopeOpener::decapsulate(&recipient, bytes, CONTEXT).err();
    assert_eq!(decapsulated(&[]), Some(EnvelopeError::MissingEncapsulation));
    assert_eq!(
        decapsulated(&[9; 32]),
        Some(EnvelopeError::ClassicalEnvelope)
    );
    let mut other_version = encapsulation;
    other_version[0] = 3;
    assert_eq!(
        decapsulated(&other_version),
        Some(EnvelopeError::UnsupportedVersion(3))
    );
    assert_eq!(
        decapsulated(&encapsulation[..ENCAPSULATION_SIZE - 1]),
        Some(EnvelopeError::InvalidEncapsulation)
    );

    let opener = EnvelopeOpener::decapsulate(&recipient, &encapsulation, CONTEXT).unwrap();
    let mut envelope = sealer.seal(PLAINTEXT, AAD);
    assert_eq!(
        opener
            .open(&envelope[..SEALED_OVERHEAD - 1], AAD)
            .unwrap_err(),
        EnvelopeError::Truncated
    );
    assert_eq!(opener.open(&[], AAD).unwrap_err(), EnvelopeError::Truncated);
    envelope[0] = 1;
    assert_eq!(
        opener.open(&envelope, AAD).unwrap_err(),
        EnvelopeError::UnsupportedVersion(1)
    );
}
