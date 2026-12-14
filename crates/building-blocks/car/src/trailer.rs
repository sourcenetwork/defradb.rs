//! The trailer: a running digest of the sections before it, and their counts.
//!
//! The trailer is the last section of a backup and is not part of its own
//! digest, so a reader that recomputes the digest over the sections it read
//! detects any section removed, added or reordered, and the trailer's CID names
//! the backup.

use cid::Cid;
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
