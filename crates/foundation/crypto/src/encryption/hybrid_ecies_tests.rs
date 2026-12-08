//! The X-Wing envelope: round trip, vector, both component secrets required,
//! tampering, and refused versions.

use std::convert::Infallible;

use ml_kem::kem::Decapsulate;
use rand::rand_core::{TryCryptoRng, TryRng};
use sha2::Digest;
use sha3::Sha3_256;
use shake::{ExtendableOutput, Shake256, Update, XofReader};
use x25519_dalek::{PublicKey, StaticSecret};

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

    fn try_next_u32(&mut self) -> std::result::Result<u32, Infallible> {
        let mut bytes = [0; 4];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn try_next_u64(&mut self) -> std::result::Result<u64, Infallible> {
        let mut bytes = [0; 8];
        self.try_fill_bytes(&mut bytes)?;
        Ok(u64::from_le_bytes(bytes))
    }

    fn try_fill_bytes(&mut self, destination: &mut [u8]) -> std::result::Result<(), Infallible> {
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
const CONTEXT: &[u8] = b"responder peer id";
const AAD: &[u8] = b"cid of the encryption block";
const PLAINTEXT: &[u8] = b"the encryption block's bytes";

fn exchange(requester: &RequestKey) -> (ReplySealer, Vec<u8>) {
    Recipient::parse(&requester.public_key())
        .unwrap()
        .encapsulate(CONTEXT)
        .unwrap()
}

#[test]
fn one_encapsulation_seals_every_block_of_a_reply() {
    let requester = RequestKey::generate();
    let (sealer, encapsulation) = exchange(&requester);
    assert_eq!(requester.public_key().len(), PUBLIC_KEY_SIZE);
    assert_eq!(requester.public_key()[0], VERSION);
    assert_eq!(encapsulation.len(), ENCAPSULATION_SIZE);
    assert_eq!(encapsulation[0], VERSION);
    let first = sealer.seal(PLAINTEXT, AAD).unwrap();
    let second = sealer.seal(PLAINTEXT, b"another cid").unwrap();
    assert_eq!(first[0], VERSION);
    assert_ne!(first[1..13], second[1..13], "each block has its own nonce");
    let opener = requester.decapsulate(&encapsulation, CONTEXT).unwrap();
    assert_eq!(opener.open(&first, AAD).unwrap().as_slice(), PLAINTEXT);
    assert_eq!(
        opener.open(&second, b"another cid").unwrap().as_slice(),
        PLAINTEXT
    );
}

#[test]
fn the_vector_is_repeatable() {
    let digest = || {
        let requester = RequestKey::from_seed(&SEED);
        let (sealer, encapsulation) = Recipient::parse(&requester.public_key())
            .unwrap()
            .encapsulate_with_rng(CONTEXT, &mut Stream::new(b"encapsulation"))
            .unwrap();
        let opener = requester.decapsulate(&encapsulation, CONTEXT).unwrap();
        assert_eq!(sealer.keys.as_slice(), opener.keys.as_slice());
        let block = sealer.seal(PLAINTEXT, AAD).unwrap();
        assert_eq!(opener.open(&block, AAD).unwrap().as_slice(), PLAINTEXT);
        let mut hasher = sha2::Sha256::new();
        Digest::update(&mut hasher, requester.public_key());
        Digest::update(&mut hasher, &encapsulation);
        Digest::update(&mut hasher, sealer.keys.as_slice());
        hex::encode(hasher.finalize())
    };
    assert_eq!(digest(), digest());
    assert_eq!(digest(), VECTOR);
}

/// SHA-256 over the requester key, the encapsulation and the reply keys of
/// [`the_vector_is_repeatable`].
const VECTOR: &str = "3174626bc0a51ee4157f065738281f088475dadaca107dc51b79d44730988693";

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
    requester: &RequestKey,
    encapsulation: &[u8],
    block: &[u8],
) -> bool {
    ReplyOpener {
        keys: derive_keys(shared, &requester.public_key(), encapsulation, CONTEXT).unwrap(),
    }
    .open(block, AAD)
    .is_ok()
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.both_keys")]
fn knowing_the_x25519_secret_without_the_ml_kem_secret_opens_nothing() {
    let requester = RequestKey::from_seed(&SEED);
    let (sealer, encapsulation) = exchange(&requester);
    let block = sealer.seal(PLAINTEXT, AAD).unwrap();
    let (ciphertext_m, ciphertext_x) = encapsulation[1..].split_at(1088);
    let public_x = &requester.public_key()[1 + 1184..];
    let (ml_kem, x25519) = components(&SEED);
    let ciphertext_m = ml_kem::Ciphertext::<ml_kem::MlKem768>::try_from(ciphertext_m).unwrap();
    let ciphertext_x_key = PublicKey::from(<[u8; 32]>::try_from(ciphertext_x).unwrap());
    let share_m = ml_kem.decapsulate(&ciphertext_m);
    let share_x = x25519.diffie_hellman(&ciphertext_x_key);

    // Both secrets: the combiner gives the shared secret, and it opens.
    let both = combine(&share_m, share_x.as_bytes(), ciphertext_x, public_x);
    assert!(opens_with(&both, &requester, &encapsulation, &block));

    // The X25519 secret, with the ML-KEM share another key decapsulates to.
    let (other_ml_kem, other_x25519) = components(&[8; 32]);
    let guessed_m = other_ml_kem.decapsulate(&ciphertext_m);
    let x25519_only = combine(&guessed_m, share_x.as_bytes(), ciphertext_x, public_x);
    assert!(!opens_with(
        &x25519_only,
        &requester,
        &encapsulation,
        &block
    ));

    // The X25519 share alone, as a classical envelope would use it.
    let classical = <[u8; 32]>::try_from(share_x.as_bytes().as_slice()).unwrap();
    assert!(!opens_with(&classical, &requester, &encapsulation, &block));

    // The ML-KEM secret, with the X25519 share another secret computes.
    let guessed_x = other_x25519.diffie_hellman(&ciphertext_x_key);
    let ml_kem_only = combine(&share_m, guessed_x.as_bytes(), ciphertext_x, public_x);
    assert!(!opens_with(
        &ml_kem_only,
        &requester,
        &encapsulation,
        &block
    ));
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.both_keys")]
fn a_changed_block_aad_context_or_encapsulation_does_not_open() {
    let requester = RequestKey::generate();
    let (sealer, encapsulation) = exchange(&requester);
    let block = sealer.seal(PLAINTEXT, AAD).unwrap();
    let opener = requester.decapsulate(&encapsulation, CONTEXT).unwrap();
    for index in [1, 13, block.len() - 33, block.len() - 1] {
        let mut tampered = block.clone();
        tampered[index] ^= 1;
        assert!(opener.open(&tampered, AAD).is_err());
    }
    assert!(opener.open(&block, b"another cid").is_err());
    let other_context = requester.decapsulate(&encapsulation, b"other").unwrap();
    assert!(other_context.open(&block, AAD).is_err());
    // A changed ML-KEM part decapsulates to another secret (implicit
    // rejection), and so does a changed X25519 share.
    for index in [1, ENCAPSULATION_SIZE - 1] {
        let mut tampered = encapsulation.clone();
        tampered[index] ^= 1;
        let opener = requester.decapsulate(&tampered, CONTEXT).unwrap();
        assert!(opener.open(&block, AAD).is_err());
    }
    let other = RequestKey::generate();
    let wrong_requester = other.decapsulate(&encapsulation, CONTEXT).unwrap();
    assert!(wrong_requester.open(&block, AAD).is_err());
    assert!(opener
        .open(&block[..ENVELOPE_OVERHEAD + HMAC_SIZE - 1], AAD)
        .is_err());
}

#[test]
fn a_non_contributory_x25519_share_is_refused() {
    let requester = RequestKey::generate();
    let (_, mut encapsulation) = exchange(&requester);
    // The identity point gives an all-zero X25519 secret.
    encapsulation[ENCAPSULATION_SIZE - 32..].fill(0);
    assert!(requester.decapsulate(&encapsulation, CONTEXT).is_err());
}

#[test]
#[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.version")]
fn values_of_version_1_or_another_shape_are_refused() {
    let unsupported = |result: Result<()>| matches!(result, Err(Error::UnsupportedEnvelope));
    let parse = |bytes: &[u8]| Recipient::parse(bytes).map(drop);
    let requester = RequestKey::generate();
    let key = requester.public_key();
    // Version 1 advertised X25519 then ML-KEM-768, 1216 bytes with no version.
    assert!(unsupported(parse(&key[1..])));
    assert!(unsupported(parse(&key[..32])));
    assert!(unsupported(parse(&[])));
    let mut other_version = key.clone();
    other_version[0] = 1;
    assert!(unsupported(parse(&other_version)));
    // An ML-KEM coefficient of 0xfff is past the modulus FIPS 203 checks.
    let mut out_of_range = key;
    out_of_range[1] = 0xff;
    out_of_range[2] |= 0x0f;
    assert!(unsupported(parse(&out_of_range)));

    let (sealer, encapsulation) = exchange(&requester);
    let decapsulate = |bytes: &[u8]| requester.decapsulate(bytes, CONTEXT).map(drop);
    // A version 1 reply carried the responder's 32-byte X25519 key.
    assert!(unsupported(decapsulate(&[9; 32])));
    assert!(unsupported(decapsulate(
        &encapsulation[..ENCAPSULATION_SIZE - 1]
    )));
    let mut other_version = encapsulation.clone();
    other_version[0] = 1;
    assert!(unsupported(decapsulate(&other_version)));

    let opener = requester.decapsulate(&encapsulation, CONTEXT).unwrap();
    let mut block = sealer.seal(PLAINTEXT, AAD).unwrap();
    block[0] = 1;
    assert!(unsupported(opener.open(&block, AAD).map(drop)));
    assert!(unsupported(opener.open(&[], AAD).map(drop)));
}

/// The nonce counts blocks, so it never repeats within a reply even when the
/// process-wide nonce source is pinned for Go-compatible test ciphertexts.
#[test]
fn blocks_of_a_reply_take_counted_nonces() {
    let requester = RequestKey::generate();
    let (sealer, _) = exchange(&requester);
    let first = sealer.seal(PLAINTEXT, AAD).unwrap();
    let second = sealer.seal(PLAINTEXT, AAD).unwrap();
    assert_eq!(first[1..13], [0; 12]);
    assert_eq!(second[1..13], [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
    assert_eq!(sealer.seal(&[], AAD).unwrap().len(), MIN_SEALED_SIZE);
}

#[test]
fn a_block_shorter_than_seal_writes_is_too_short() {
    let requester = RequestKey::generate();
    let (_, encapsulation) = exchange(&requester);
    let opener = requester.decapsulate(&encapsulation, CONTEXT).unwrap();
    let mut short = vec![0; MIN_SEALED_SIZE - 1];
    short[0] = VERSION;
    assert!(opener
        .open(&short, AAD)
        .unwrap_err()
        .to_string()
        .contains("too short"));
}

#[test]
#[ignore = "measurement; run with --release --ignored --nocapture"]
fn hybrid_envelope_size_and_time() {
    let body = defra_core::Encryption::new(vec![0x5a; 32])
        .to_dag_cbor()
        .unwrap();
    let iterations = 1_000;
    let keys_per_reply = 100;

    let generate_started = std::time::Instant::now();
    let requesters = (0..iterations)
        .map(|_| RequestKey::generate())
        .collect::<Vec<_>>();
    let generate_elapsed = generate_started.elapsed();
    let requester = &requesters[0];
    let recipient = Recipient::parse(&requester.public_key()).unwrap();

    let encapsulate_started = std::time::Instant::now();
    let replies = (0..iterations)
        .map(|_| recipient.encapsulate(CONTEXT).unwrap())
        .collect::<Vec<_>>();
    let encapsulate_elapsed = encapsulate_started.elapsed();

    let decapsulate_started = std::time::Instant::now();
    for (_, encapsulation) in &replies {
        requester.decapsulate(encapsulation, CONTEXT).unwrap();
    }
    let decapsulate_elapsed = decapsulate_started.elapsed();

    let (sealer, encapsulation) = &replies[0];
    let seal_started = std::time::Instant::now();
    let blocks = (0..iterations * keys_per_reply)
        .map(|_| sealer.seal(&body, AAD).unwrap())
        .collect::<Vec<_>>();
    let seal_elapsed = seal_started.elapsed();

    let opener = requester.decapsulate(encapsulation, CONTEXT).unwrap();
    let open_started = std::time::Instant::now();
    for block in &blocks {
        assert_eq!(*opener.open(block, AAD).unwrap(), body);
    }
    let open_elapsed = open_started.elapsed();

    let per_key = (iterations * keys_per_reply) as u32;
    eprintln!(
        "X-Wing envelope: requester key {} bytes, encapsulation {} bytes, \
         {}-byte block sealed to {} bytes; generate {:?}, encapsulate {:?}, \
         decapsulate {:?} per reply; seal {:?}, open {:?} per key",
        requester.public_key().len(),
        encapsulation.len(),
        body.len(),
        blocks[0].len(),
        generate_elapsed / iterations as u32,
        encapsulate_elapsed / iterations as u32,
        decapsulate_elapsed / iterations as u32,
        seal_elapsed / per_key,
        open_elapsed / per_key,
    );
    assert!(encapsulate_elapsed.as_secs() < 10 && decapsulate_elapsed.as_secs() < 10);
}
