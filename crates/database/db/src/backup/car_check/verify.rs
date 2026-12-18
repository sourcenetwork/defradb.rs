//! `defradb backup verify` (`defra.backup.car.verify`): checks backup files
//! with no node, fed as their bytes are read.
//!
//! The archive reader checks every frame's checksum, every block against its
//! CID and the trailer's counts and digest. This adds that every block a
//! block names came before it, in its file or a file before it, the trailer's
//! seal (`defra.backup.car.seal`), and, when asked, every signature. A file
//! writes a signature before the block it signs, so a signature is held only
//! until its block arrives.

use car::{ArchiveReader, BackupKind, Event, HeaderRecord, ReaderOptions};
use cid::Cid;
use defra_core::block::{Block, Signature};
use rapidhash::{RapidHashMap, RapidHashSet};

use crate::backup::links::links_of;
use crate::backup::seal;
use crate::backup::{BackupError, ChainCollections, ChainError, ChainOrder};

/// A check of backup files, in the order a restore reads them.
#[derive(Debug, Default)]
pub struct Verifier {
    /// Every block of the files read so far.
    seen: RapidHashSet<Cid>,
    /// Whether signatures are checked.
    signatures: bool,
    /// Signatures whose block has not arrived.
    pending: RapidHashMap<Cid, Signature>,
    /// Whether the files must form one chain (`--chain`).
    chain: bool,
    /// Where the file being read stands in the chain.
    position: usize,
    /// The base file's collections and node, which every later file must
    /// match, and the trailer CIDs of the files before the one being read.
    base: Option<ChainBase>,
    /// One trailer per finished file, in order.
    trailers: Vec<Cid>,
    /// The signer a sealed file must have, when the caller named one
    /// (`defra.backup.car.seal.verify`).
    signer: Option<String>,
}

/// What a chain's later files are checked against: the base's collections and
/// node.
#[derive(Debug)]
struct ChainBase {
    collections: Vec<String>,
    node: String,
}

/// One file of a [`Verifier`], read as its bytes arrive.
pub struct VerifyFile<'verifier> {
    verifier: &'verifier mut Verifier,
    reader: ArchiveReader,
    trailer: Option<Cid>,
    seal: Option<car::TrailerRecord>,
    chained: bool,
}

impl Verifier {
    /// A check that verifies every signature when `signatures` is set.
    pub fn new(signatures: bool) -> Self {
        Self {
            signatures,
            ..Self::default()
        }
    }

    /// A check that also holds the files to one chain, in order
    /// (`defra.backup.car.verify.chain`): each file's kind and parents as the
    /// files before it give them.
    pub fn chain(signatures: bool) -> Self {
        Self {
            signatures,
            chain: true,
            ..Self::default()
        }
    }

    /// A check that also holds every file to the signer `did`
    /// (`defra.backup.car.seal.verify`).
    pub fn signed_by(mut self, did: String) -> Self {
        self.signer = Some(did);
        self
    }

    /// Starts the next file.
    pub fn file(&mut self) -> crate::Result<VerifyFile<'_>> {
        Ok(VerifyFile {
            verifier: self,
            reader: ArchiveReader::new(ReaderOptions::default()).map_err(BackupError::from)?,
            trailer: None,
            seal: None,
            chained: false,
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

    /// Checks the end of the file: the CID its trailer names it by, and the
    /// signer its seal names once the seal verifies (`defra.backup.car.seal`).
    ///
    /// The seal is checked before the file joins the chain, so a file of the
    /// wrong signer is refused before the next one is read against it.
    pub fn finish(mut self) -> crate::Result<(Cid, Option<String>)> {
        self.reader.end();
        self.drain()?;
        let trailer = self
            .trailer
            .ok_or(BackupError::Archive(car::Error::Truncated))?;
        let seal = match &self.seal {
            Some(record) => match &self.verifier.signer {
                Some(expected) => seal::verify_as(record, expected)?,
                None => seal::verify(record)?,
            },
            None => match &self.verifier.signer {
                Some(expected) => return Err(BackupError::SealMissing(expected.clone()).into()),
                None => None,
            },
        };
        if self.chained {
            // The file joins the chain, the next one checked against it.
            self.verifier.trailers.push(trailer);
            self.verifier.position += 1;
        }
        Ok((trailer, seal))
    }

    fn drain(&mut self) -> Result<(), BackupError> {
        while let Some(event) = self.reader.next_event()? {
            match event {
                Event::Block { cid, bytes } => self.verifier.block(cid, &bytes)?,
                Event::Unknown { cid } => {
                    self.verifier.seen.insert(cid);
                }
                Event::Header(header) => {
                    if !self.verifier.chain {
                        continue;
                    }
                    // The chain is checked at the header, before any block: a
                    // file whose parents are not the files before it is
                    // refused for that, not for the links it means them to
                    // hold (`defra.backup.car.verify.chain`).
                    let header = std::sync::Arc::unwrap_or_clone(header);
                    self.verifier.check_chain(&header)?;
                    self.chained = true;
                }
                // The seal is checked at the end, before the file joins the
                // chain, so a file of the wrong signer is refused before the
                // next one is read against it.
                Event::Trailer { cid, record } => {
                    self.trailer = Some(cid);
                    self.seal = Some(record);
                }
                Event::Record(_) | Event::End => {}
            }
        }
        Ok(())
    }
}

impl Verifier {
    /// Checks the file `header` names at its place in the chain, before its
    /// blocks are read (`defra.backup.car.verify.chain`).
    fn check_chain(&mut self, header: &HeaderRecord) -> Result<(), BackupError> {
        let position = self.position;
        if position == 0 {
            if header.kind != BackupKind::Full || !header.parents.is_empty() {
                return Err(BackupError::Chain(ChainError::FirstIncremental));
            }
            self.base = Some(ChainBase {
                collections: header.collections.clone(),
                node: header.node.clone(),
            });
            return Ok(());
        }
        if header.kind != BackupKind::Incremental {
            return Err(BackupError::Chain(ChainError::LaterFull(position)));
        }
        if header.parents != self.trailers {
            return Err(BackupError::Chain(ChainError::Order(ChainOrder {
                position,
                names: header.parents.clone(),
                expected: self.trailers.clone(),
            })));
        }
        let base = self
            .base
            .as_ref()
            .ok_or(BackupError::Chain(ChainError::FirstIncremental))?;
        if crate::backup::car_export::normalized(header.collections.iter().map(String::as_str))
            != crate::backup::car_export::normalized(base.collections.iter().map(String::as_str))
        {
            return Err(BackupError::Chain(ChainError::Collections(
                ChainCollections {
                    position,
                    covered: header.collections.clone(),
                    base: base.collections.clone(),
                },
            )));
        }
        if header.node != base.node {
            return Err(BackupError::Chain(ChainError::Node(position)));
        }
        Ok(())
    }
}
