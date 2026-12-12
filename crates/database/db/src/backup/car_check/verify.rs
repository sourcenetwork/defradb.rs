//! `defradb backup verify` (`defra.backup.car.verify`): checks backup files
//! with no node, fed as their bytes are read.
//!
//! The archive reader checks every frame's checksum, every block against its
//! CID and the trailer's counts and digest. This adds that every block a
//! block names came before it, in its file or a file before it, and, when
//! asked, every signature. A file writes a signature before the block it
//! signs, so a signature is held only until its block arrives.

use car::{ArchiveReader, Event, ReaderOptions};
use cid::Cid;
use defra_core::block::{Block, Signature};
use rapidhash::{RapidHashMap, RapidHashSet};

use crate::backup::links::links_of;
use crate::backup::BackupError;

/// A check of backup files, in the order a restore reads them.
#[derive(Debug, Default)]
pub struct Verifier {
    /// Every block of the files read so far.
    seen: RapidHashSet<Cid>,
    /// Whether signatures are checked.
    signatures: bool,
    /// Signatures whose block has not arrived.
    pending: RapidHashMap<Cid, Signature>,
}

/// One file of a [`Verifier`], read as its bytes arrive.
pub struct VerifyFile<'verifier> {
    verifier: &'verifier mut Verifier,
    reader: ArchiveReader,
    trailer: Option<Cid>,
}

impl Verifier {
    /// A check that verifies every signature when `signatures` is set.
    pub fn new(signatures: bool) -> Self {
        Self {
            signatures,
            ..Self::default()
        }
    }

    /// Starts the next file.
    pub fn file(&mut self) -> crate::Result<VerifyFile<'_>> {
        Ok(VerifyFile {
            verifier: self,
            reader: ArchiveReader::new(ReaderOptions::default()).map_err(BackupError::from)?,
            trailer: None,
        })
    }

    fn block(&mut self, cid: Cid, bytes: &[u8]) -> Result<(), BackupError> {
        for named in links_of(&cid, bytes)? {
            if !self.seen.contains(&named) {
                return Err(BackupError::UnknownLink(Box::new((cid, named))));
            }
        }
        if self.signatures && !self.seen.contains(&cid) {
            self.check_signature(cid, bytes)?;
        }
        self.seen.insert(cid);
        Ok(())
    }

    fn check_signature(&mut self, cid: Cid, bytes: &[u8]) -> Result<(), BackupError> {
        match Block::from_dag_cbor(bytes) {
            Ok(block) => {
                let Some(signature_cid) = block.signature else {
                    return Ok(());
                };
                let Some(signature) = self.pending.remove(&signature_cid) else {
                    return Err(BackupError::InvalidSignature(cid));
                };
                crate::block::verify::verified_signature_signer_did(&block, &signature)
                    .map(drop)
                    .map_err(|_| BackupError::InvalidSignature(cid))
            }
            Err(_) => {
                if let Ok(signature) = serde_ipld_dagcbor::from_slice::<Signature>(bytes) {
                    self.pending.insert(cid, signature);
                }
                Ok(())
            }
        }
    }
}

impl VerifyFile<'_> {
    /// Checks the next bytes of the file, of any length: the reader takes them
    /// a frame's room at a time, each drained before the next.
    pub fn feed(&mut self, mut bytes: &[u8]) -> crate::Result<()> {
        while !bytes.is_empty() {
            let (now, rest) = bytes.split_at(super::take(self.reader.input_room(), bytes.len()));
            self.reader.feed(now).map_err(BackupError::from)?;
            self.drain()?;
            bytes = rest;
        }
        Ok(())
    }

    /// Checks the end of the file: the CID its trailer names it by.
    pub fn finish(mut self) -> crate::Result<Cid> {
        self.reader.end();
        self.drain()?;
        Ok(self
            .trailer
            .ok_or(BackupError::Archive(car::Error::Truncated))?)
    }

    fn drain(&mut self) -> Result<(), BackupError> {
        while let Some(event) = self.reader.next_event()? {
            match event {
                Event::Block { cid, bytes } => self.verifier.block(cid, &bytes)?,
                Event::Unknown { cid } => {
                    self.verifier.seen.insert(cid);
                }
                Event::Trailer { cid, .. } => self.trailer = Some(cid),
                Event::Header(_) | Event::Record(_) | Event::End => {}
            }
        }
        Ok(())
    }
}
