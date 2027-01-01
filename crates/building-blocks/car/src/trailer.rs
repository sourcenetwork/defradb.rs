//! The trailer: a running digest of the sections before it, and their counts.
//!
//! The trailer is the last section of a backup and is not part of its own
//! digest, so a reader that recomputes the digest over the sections it read
//! detects any section removed, added or reordered, and the trailer's CID names
//! the backup.

use cid::Cid;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{Error, Result};
use crate::record::TrailerRecord;
use crate::section::{record_cid, SHA2_256_LEN};

/// The digest and counts of the sections written so far.
#[derive(Debug, Default, Clone)]
pub struct TrailerDigest {
    hasher: Sha256,
    blocks: u64,
    bytes: u64,
}

impl TrailerDigest {
    /// A digest with nothing hashed yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Folds one section in: its CID's bytes into the digest, and its payload
    /// into the counts.
    pub fn section(&mut self, cid: &Cid, payload_len: usize) {
        struct HasherWriter<'a>(&'a mut Sha256);
        impl std::io::Write for HasherWriter<'_> {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.update(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        // A CID's bytes go straight into the hasher, without a copy.
        let written = cid
            .write_bytes(HasherWriter(&mut self.hasher))
            .expect("a SHA-256 hasher takes every byte");
        debug_assert_eq!(written, cid.encoded_len());
        self.blocks += 1;
        self.bytes += payload_len as u64;
    }

    /// The number of sections folded in.
    pub fn blocks(&self) -> u64 {
        self.blocks
    }

    /// The total payload bytes of the sections folded in.
    pub fn bytes(&self) -> u64 {
        self.bytes
    }

    /// The trailer closing a stream of these sections.
    pub fn trailer(&self) -> TrailerRecord {
        TrailerRecord::new(
            self.blocks,
            self.bytes,
            self.hasher.clone().finalize().into(),
        )
    }

    /// Refuses a trailer whose counts or digest do not describe these sections.
    pub fn verify(&self, trailer: &TrailerRecord) -> Result<()> {
        if trailer.blocks != self.blocks || trailer.bytes != self.bytes {
            return Err(Error::TrailerMismatch);
        }
        let digest: [u8; SHA2_256_LEN] = self.hasher.clone().finalize().into();
        if trailer.digest != digest {
            return Err(Error::TrailerMismatch);
        }
        Ok(())
    }
}

/// The CID a trailer names its backup by.
pub fn trailer_cid(trailer: &TrailerRecord) -> Result<Cid> {
    record_cid(&trailer.encode()?)
}

/// The domain-separation prefix of a seal's signed message.
///
/// A seal signs a message no block signature ever does: this prefix, then the
/// trailer's claims. A seal can therefore never be replayed as a block's
/// signature, nor a block's as a seal's (`proofs/lean/BackupSeal.lean`).
pub const SEAL_DOMAIN: &[u8] = b"defradb.backup.seal.v1";

/// The signature a node makes over a trailer, in the same shape a document
/// block's signature has: the algorithm, the signer's public key and the
/// signature value.
///
/// The signature scheme is the node identity's own, so its verification is the
/// block signatures' own: the verifier's, in `crates/database/db/src/backup/seal.rs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Seal {
    /// The signature's algorithm, as a block signature's header names it
    /// (`"EdDSA"`, `"ES256K"`, `"ES256"`, `"ML-DSA-65"`, `"EdDSA-MLDSA65"`).
    #[serde(rename = "type")]
    pub sig_type: String,
    /// The signer's public key, hex, as a block signature's identity holds it.
    #[serde(with = "serde_bytes")]
    pub identity: Vec<u8>,
    /// The signature over [`seal_message`].
    #[serde(with = "serde_bytes")]
    pub value: Vec<u8>,
}

/// The bytes a seal signs: the domain prefix, then the trailer's `blocks` and
/// `bytes` as unsigned 64-bit little-endian integers, then its `digest`.
///
/// A trailer's digest is SHA-256 over every section's CID bytes in file order,
/// and each block's bytes must hash to its CID, so a seal over these bytes
/// commits to every block the file holds and to their order
/// (`defradb.backup.car.seal`).
pub fn seal_message(trailer: &TrailerRecord) -> Vec<u8> {
    let mut message = Vec::with_capacity(SEAL_DOMAIN.len() + 8 + 8 + SHA2_256_LEN);
    message.extend_from_slice(SEAL_DOMAIN);
    message.extend_from_slice(&trailer.blocks.to_le_bytes());
    message.extend_from_slice(&trailer.bytes.to_le_bytes());
    message.extend_from_slice(&trailer.digest);
    message
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Event;

    /// The signature a test sealer makes: the message's own bytes, so a seal
    /// over other claims never verifies.
    struct Echo;

    impl crate::writer::Sealer for Echo {
        fn seal(&self, trailer: &TrailerRecord) -> crate::Result<Option<Seal>> {
            Ok(Some(Seal {
                sig_type: "EdDSA".to_owned(),
                identity: b"signer".to_vec(),
                value: seal_message(trailer),
            }))
        }
    }

    #[test]
    fn a_seal_signs_its_trailers_claims_and_no_others() {
        let trailer = TrailerRecord::new(3, 4096, [7; 32]);
        let message = seal_message(&trailer);
        // The domain, the two counts little-endian, then the digest: 22 + 8 +
        // 8 + 32 bytes, at fixed places.
        assert_eq!(message.len(), 70);
        assert_eq!(&message[..SEAL_DOMAIN.len()], SEAL_DOMAIN);
        assert_eq!(&message[22..30], &3u64.to_le_bytes());
        assert_eq!(&message[30..38], &4096u64.to_le_bytes());
        assert_eq!(&message[38..], &[7; 32]);
        // A seal's message is never a block's: the domain prefix separates
        // them, and a different claim gives a different message.
        let other = TrailerRecord::new(4, 4096, [7; 32]);
        assert_ne!(seal_message(&other), message);
        let other = TrailerRecord::new(3, 4097, [7; 32]);
        assert_ne!(seal_message(&other), message);
        let other = TrailerRecord::new(3, 4096, [8; 32]);
        assert_ne!(seal_message(&other), message);
    }

    #[test]
    fn a_sealed_trailer_round_trips_and_an_unsealed_one_holds_no_field() {
        // An unsealed trailer's bytes carry no seal field at all, so an older
        // reader reads them as it did.
        let plain = TrailerRecord::new(1, 2, [3; 32]);
        let encoded = plain.encode().expect("encoded");
        let decoded = TrailerRecord::decode(&encoded).expect("decoded");
        assert_eq!(decoded, plain);
        assert!(decoded.seal.is_none());

        let sealed = plain.clone().sealed(Seal {
            sig_type: "EdDSA".to_owned(),
            identity: b"signer".to_vec(),
            value: vec![1, 2, 3],
        });
        let encoded = sealed.encode().expect("encoded");
        assert_eq!(TrailerRecord::decode(&encoded).expect("decoded"), sealed);
        // DAG-CBOR orders the map's keys by length, so `seal` is written
        // before `bytes` and `blocks`: a reader that does not know the field
        // still reads the claims.
        let seal_at = encoded
            .windows(4)
            .position(|window| window == b"seal")
            .expect("the seal field is written");
        let bytes_at = encoded
            .windows(5)
            .position(|window| window == b"bytes")
            .expect("the bytes field is written");
        assert!(seal_at < bytes_at, "seal is a shorter key than bytes");
        let claims = seal_message(&plain);
        let decoded = TrailerRecord::decode(&encoded).expect("decoded");
        assert_eq!(seal_message(&decoded), claims);
    }

    #[test]
    fn a_sealer_makes_the_trailers_seal() {
        let mut writer =
            crate::ArchiveWriter::new(crate::WriterOptions::default()).expect("writer");
        writer
            .header(&crate::HeaderRecord::new(
                crate::BackupKind::Full,
                0,
                Vec::new(),
                "peer".to_string(),
                Vec::new(),
            ))
            .expect("header");
        let finish = writer.finish_sealed(&Echo).expect("finish");
        // The trailer's own CID names the sealed file, and its seal is over
        // its claims.
        let mut reader =
            crate::ArchiveReader::new(crate::ReaderOptions::default()).expect("reader");
        let file = finish.chunks.concat();
        reader.feed(&file).expect("fed");
        while let Some(event) = reader.next_event().expect("event") {
            if let Event::Trailer { record, .. } = event {
                let seal = record.seal.clone().expect("sealed");
                assert_eq!(seal.value, seal_message(&record));
                return;
            }
        }
        panic!("no trailer");
    }
}
