//! Versioned X25519 and ML-KEM-768 envelopes for peer key delivery.

use hkdf::Hkdf;
use hmac::{Hmac, Mac};
use ml_kem::{
    ml_kem_768::{Ciphertext, DecapsulationKey, EncapsulationKey},
    Decapsulate, Encapsulate, Kem, KeyExport, MlKem768,
};
use sha2::Sha256;
use x25519_dalek::{PublicKey, StaticSecret};
use zeroize::Zeroizing;

use crate::Result;

use crate::encryption::aes::{decrypt_aes, encrypt_aes};
use crate::error::crypto_error;
use crate::types::{AES_KEY_SIZE, HMAC_KEY_SIZE, HMAC_SIZE, X25519_PUBLIC_KEY_SIZE};

const VERSION: u8 = 1;
const DOMAIN: &[u8] = b"DefraDB KMS hybrid envelope v1";
const KEM_PUBLIC_SIZE: usize = 1184;
const KEM_CIPHERTEXT_SIZE: usize = 1088;
pub const PUBLIC_KEY_SIZE: usize = X25519_PUBLIC_KEY_SIZE + KEM_PUBLIC_SIZE;
pub const ENVELOPE_OVERHEAD: usize = 1 + KEM_CIPHERTEXT_SIZE;
type RecordKeys = Zeroizing<[u8; AES_KEY_SIZE + HMAC_KEY_SIZE]>;

/// The requester's private keys, retained only for the life of its request.
pub struct RequestKey {
    x25519: StaticSecret,
    kem: DecapsulationKey,
    public_key: [u8; PUBLIC_KEY_SIZE],
}

impl RequestKey {
    pub fn generate(x25519: StaticSecret) -> Self {
        let (kem, _) = MlKem768::generate_keypair();
        let mut public_key = [0; PUBLIC_KEY_SIZE];
        public_key[..X25519_PUBLIC_KEY_SIZE].copy_from_slice(PublicKey::from(&x25519).as_bytes());
        public_key[X25519_PUBLIC_KEY_SIZE..].copy_from_slice(&kem.encapsulation_key().to_bytes());
        Self {
            x25519,
            kem,
            public_key,
        }
    }

    pub fn public_key(&self) -> Vec<u8> {
        self.public_key.to_vec()
    }

    pub fn open(&self, envelope: &[u8], responder: &[u8], context: &[u8]) -> Result<Vec<u8>> {
        let (kem_ciphertext, record) = split_envelope(envelope)?;
        let x25519 = parse_x25519(responder)?;
        let kem_secret = Zeroizing::new(self.kem.decapsulate(&kem_ciphertext));
        let keys = derive_keys(
            &self.x25519,
            &x25519,
            &kem_secret,
            &self.public_key,
            responder,
            &kem_ciphertext,
            context,
        )?;
        let (encrypted, tag) = record.split_at(record.len() - HMAC_SIZE);
        let mac = record_mac(&keys, encrypted)?;
        mac.verify_slice(tag)
            .map_err(|_| crypto_error("hybrid envelope authentication failed"))?;
        decrypt_aes(None, encrypted, &keys[..AES_KEY_SIZE], context)
    }
}

/// A validated requester key, shared by all wraps in one reply.
pub struct Recipient {
    x25519: PublicKey,
    kem: EncapsulationKey,
    public_key: [u8; PUBLIC_KEY_SIZE],
}

impl Recipient {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let public_key: [u8; PUBLIC_KEY_SIZE] = bytes
            .try_into()
            .map_err(|_| crypto_error("invalid hybrid recipient key size"))?;
        let (x25519, kem) = public_key.split_at(X25519_PUBLIC_KEY_SIZE);
        let kem = kem
            .try_into()
            .map_err(|_| crypto_error("invalid ML-KEM key size"))?;
        Ok(Self {
            x25519: parse_x25519(x25519)?,
            kem: EncapsulationKey::new(&kem)
                .map_err(|_| crypto_error("invalid ML-KEM-768 encapsulation key"))?,
            public_key,
        })
    }

    pub fn seal(
        &self,
        plaintext: &[u8],
        responder: &StaticSecret,
        context: &[u8],
    ) -> Result<Vec<u8>> {
        let (kem_ciphertext, kem_secret) = self.kem.encapsulate();
        let kem_secret = Zeroizing::new(kem_secret);
        let keys = derive_keys(
            responder,
            &self.x25519,
            &kem_secret,
            &self.public_key,
            PublicKey::from(responder).as_bytes(),
            &kem_ciphertext,
            context,
        )?;
        let (encrypted, _) = encrypt_aes(plaintext, &keys[..AES_KEY_SIZE], context, true)?;
        let tag = record_mac(&keys, &encrypted)?.finalize().into_bytes();
        let mut envelope = Vec::with_capacity(ENVELOPE_OVERHEAD + encrypted.len() + tag.len());
        envelope.push(VERSION);
        envelope.extend_from_slice(&kem_ciphertext);
        envelope.extend_from_slice(&encrypted);
        envelope.extend_from_slice(&tag);
        Ok(envelope)
    }
}

fn parse_x25519(bytes: &[u8]) -> Result<PublicKey> {
    let bytes: [u8; X25519_PUBLIC_KEY_SIZE] = bytes
        .try_into()
        .map_err(|_| crypto_error("invalid X25519 key size"))?;
    Ok(PublicKey::from(bytes))
}

fn split_envelope(envelope: &[u8]) -> Result<(Ciphertext, &[u8])> {
    if envelope.first() != Some(&VERSION) || envelope.len() < ENVELOPE_OVERHEAD + HMAC_SIZE {
        return Err(crypto_error("expected a version 1 hybrid envelope"));
    }
    let ciphertext = envelope[1..ENVELOPE_OVERHEAD]
        .try_into()
        .map_err(|_| crypto_error("invalid ML-KEM ciphertext size"))?;
    Ok((ciphertext, &envelope[ENVELOPE_OVERHEAD..]))
}

fn derive_keys(
    private: &StaticSecret,
    public: &PublicKey,
    kem_secret: &[u8],
    recipient: &[u8],
    responder: &[u8],
    kem_ciphertext: &[u8],
    context: &[u8],
) -> Result<RecordKeys> {
    let classical = private.diffie_hellman(public);
    if !classical.was_contributory() {
        return Err(crypto_error("X25519 key has no contribution"));
    }
    let mut secrets = Zeroizing::new([0; 64]);
    secrets[..32].copy_from_slice(classical.as_bytes());
    secrets[32..].copy_from_slice(kem_secret);
    let hkdf = Hkdf::<Sha256>::new(Some(DOMAIN), secrets.as_slice());
    let mut keys = Zeroizing::new([0; AES_KEY_SIZE + HMAC_KEY_SIZE]);
    // The three public values have fixed lengths, followed by the request context.
    hkdf.expand_multi_info(
        &[recipient, responder, kem_ciphertext, context],
        keys.as_mut(),
    )
    .map_err(|_| crypto_error("hybrid envelope key derivation failed"))?;
    Ok(keys)
}

fn record_mac(keys: &RecordKeys, encrypted: &[u8]) -> Result<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&keys[AES_KEY_SIZE..])
        .map_err(|_| crypto_error("invalid hybrid envelope HMAC key"))?;
    mac.update(encrypted);
    Ok(mac)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.both_keys")]
    fn key_derivation_requires_both_secrets_with_the_same_public_transcript() {
        let private = StaticSecret::from([5; 32]);
        let other_private = StaticSecret::from([6; 32]);
        let public = PublicKey::from([7; 32]);
        let recipient = [3; PUBLIC_KEY_SIZE];
        let ciphertext = [4; KEM_CIPHERTEXT_SIZE];
        let derive = |private: &StaticSecret, kem_secret: &[u8; 32]| {
            derive_keys(
                private,
                &public,
                kem_secret,
                &recipient,
                public.as_bytes(),
                &ciphertext,
                b"context",
            )
            .unwrap()
        };

        let keys = derive(&private, &[1; 32]);
        let wrong_kem = derive(&private, &[2; 32]);
        let wrong_x25519 = derive(&other_private, &[1; 32]);
        assert_eq!(
            keys.as_slice(),
            &[
                0x1e, 0x9b, 0x0f, 0xb8, 0xd9, 0xc2, 0x05, 0xcc, 0x67, 0x1f, 0x92, 0xff, 0x42, 0xbc,
                0x13, 0xd3, 0xc7, 0x06, 0xd4, 0x73, 0xd6, 0x48, 0x1b, 0xc6, 0xff, 0xb0, 0xbe, 0xc0,
                0xb4, 0x1e, 0x7f, 0x19, 0x0e, 0x8a, 0x76, 0xae, 0xe7, 0x39, 0x91, 0xe4, 0x2e, 0x57,
                0x20, 0xf7, 0xe5, 0x84, 0xf4, 0x86, 0x6f, 0x27, 0x43, 0xd8, 0xb0, 0x30, 0xf3, 0xcf,
                0x56, 0x49, 0x61, 0x91, 0x68, 0xf2, 0x26, 0xa4,
            ]
        );
        for wrong in [wrong_kem, wrong_x25519] {
            assert!(keys[..AES_KEY_SIZE] != wrong[..AES_KEY_SIZE]);
            assert!(keys[AES_KEY_SIZE..] != wrong[AES_KEY_SIZE..]);
        }
    }

    #[test]
    #[mantra_macros::req_test("defra.encryption.peer.hybrid_key_envelope.both_keys")]
    fn both_private_keys_and_the_original_ciphertext_are_required() {
        let classical = crate::generate_x25519().unwrap();
        let mut requester = RequestKey::generate(classical.clone());
        let responder = crate::generate_x25519().unwrap();
        let responder_public = PublicKey::from(&responder);
        let recipient = Recipient::parse(&requester.public_key()).unwrap();
        let mut envelope = recipient
            .seal(b"key block", &responder, b"context")
            .unwrap();
        let open = |requester: &RequestKey, envelope: &[u8], context: &[u8]| {
            requester.open(envelope, responder_public.as_bytes(), context)
        };
        assert_eq!(
            open(&requester, &envelope, b"context").unwrap(),
            b"key block"
        );
        assert!(open(&requester, &envelope, b"wrong context").is_err());
        let classical_only = RequestKey::generate(classical);
        assert!(open(&classical_only, &envelope, b"context").is_err());
        let wrong_x25519 = crate::generate_x25519().unwrap();
        let original_x25519 = std::mem::replace(&mut requester.x25519, wrong_x25519);
        assert!(open(&requester, &envelope, b"context").is_err());
        requester.x25519 = original_x25519;
        let truncated = &envelope[..ENVELOPE_OVERHEAD + HMAC_SIZE - 1];
        assert!(open(&requester, truncated, b"context").is_err());
        let other_responder = crate::generate_x25519().unwrap();
        assert!(requester
            .open(
                &envelope,
                PublicKey::from(&other_responder).as_bytes(),
                b"context"
            )
            .is_err());
        envelope[1] ^= 1;
        assert!(open(&requester, &envelope, b"context").is_err());
        envelope[0] = 0;
        assert!(open(&requester, &envelope, b"context").is_err());
    }

    #[test]
    #[ignore = "measurement; run with --release --ignored --nocapture"]
    fn hybrid_envelope_size_and_time() {
        let requester = RequestKey::generate(crate::generate_x25519().unwrap());
        let responder = crate::generate_x25519().unwrap();
        let recipient = Recipient::parse(&requester.public_key()).unwrap();
        let body = defra_core::Encryption::new(vec![0x5a; 32])
            .to_dag_cbor()
            .unwrap();
        let iterations = 1_000;

        let seal_started = std::time::Instant::now();
        let envelopes = (0..iterations)
            .map(|_| recipient.seal(&body, &responder, b"context").unwrap())
            .collect::<Vec<_>>();
        let seal_elapsed = seal_started.elapsed();

        let responder_public = PublicKey::from(&responder);
        let open_started = std::time::Instant::now();
        for envelope in &envelopes {
            assert_eq!(
                requester
                    .open(envelope, responder_public.as_bytes(), b"context")
                    .unwrap(),
                body
            );
        }
        let open_elapsed = open_started.elapsed();

        eprintln!(
            "hybrid envelope: {} bytes, seal {:?}/key, open {:?}/key",
            envelopes[0].len(),
            seal_elapsed / iterations,
            open_elapsed / iterations,
        );
        assert!(seal_elapsed.as_secs() < 10 && open_elapsed.as_secs() < 10);
    }
}
