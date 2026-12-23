//! `defradb backup inspect` (`defra.backup.car.inspect`): what a backup file
//! holds, read with no node.
//!
//! Every collection the file holds a version state record of is listed,
//! whether or not any document or collection record follows: an empty
//! collection is listed with zero counts. A block after the first doc or
//! coll record counts toward the collection its collection version names,
//! read from the file's version state records: a chunk delete, which no
//! record of its own precedes, counts toward its chunk collection, the
//! collection whose doc record named it. A block that names no version (an
//! encryption block, a signature) counts toward the collection of the next
//! block that does, or of the record before it when none follows. Blocks
//! before the first doc or coll record are definitions, state and lenses,
//! counted toward no collection. A collection is named by its definition
//! block, the one whose CID is its collection ID.

use std::fmt;

use car::{ArchiveReader, BackupKind, Event, HeaderRecord, ReaderOptions, Record, StateRecord};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta};
use rapidhash::RapidHashMap;

use crate::backup::BackupError;

/// One collection of a backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InspectedCollection {
    /// Its collection ID.
    pub id: Cid,
    /// Its name, when the file holds its definition.
    pub name: Option<String>,
    /// Its documents.
    pub documents: u64,
    /// Its blocks: its documents' and its own history's.
    pub blocks: u64,
}

/// What a backup file holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Inspection {
    pub header: HeaderRecord,
    /// The collections, in the order the file first names them.
    pub collections: Vec<InspectedCollection>,
    pub frames: usize,
    pub uncompressed: u64,
    pub compressed: u64,
    pub trailer: Cid,
    /// The seal's signer DID, or `None` when the file has no seal
    /// (`defra.backup.car.seal.verify`).
    pub sealed_by: Option<String>,
}

/// Reads a backup file as its bytes arrive.
pub struct Inspector {
    reader: ArchiveReader,
    header: Option<HeaderRecord>,
    names: Vec<(Cid, String)>,
    collections: Vec<InspectedCollection>,
    /// The collection ID of each collection version the file names, by the
    /// version's CID string as blocks name it.
    versions: RapidHashMap<String, Cid>,
    current: Option<usize>,
    /// Blocks after the first record still owed a collection.
    pending: u64,
    trailer: Option<Cid>,
    /// The trailer's record, whose seal names the file's signer.
    trailer_record: Option<car::TrailerRecord>,
}

impl Inspector {
    pub fn new() -> crate::Result<Self> {
        Ok(Self {
            reader: ArchiveReader::new(ReaderOptions::default()).map_err(BackupError::from)?,
            header: None,
            names: Vec::new(),
            collections: Vec::new(),
            versions: RapidHashMap::default(),
            current: None,
            pending: 0,
            trailer: None,
            trailer_record: None,
        })
    }

    /// Reads the next bytes of the file, of any length: the reader takes them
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

    /// Reads the end of the file.
    pub fn finish(mut self) -> crate::Result<Inspection> {
        self.reader.end();
        self.drain()?;
        let (Some(header), Some(trailer)) = (self.header, self.trailer) else {
            return Err(BackupError::Archive(car::Error::Truncated).into());
        };
        let entries = self
            .reader
            .seek_table()
            .map(|table| table.entries().to_vec())
            .unwrap_or_default();
        let mut collections = self.collections;
        for collection in &mut collections {
            collection.name = self
                .names
                .iter()
                .find(|(id, _)| *id == collection.id)
                .map(|(_, name)| name.clone());
        }
        let sealed_by = match &self.trailer_record {
            Some(record) => crate::backup::seal::verify(record)?,
            None => None,
        };
        Ok(Inspection {
            header,
            collections,
            frames: entries.len(),
            uncompressed: entries.iter().map(|e| u64::from(e.uncompressed)).sum(),
            compressed: entries.iter().map(|e| u64::from(e.compressed)).sum(),
            trailer,
            sealed_by,
        })
    }

    fn drain(&mut self) -> Result<(), BackupError> {
        while let Some(event) = self.reader.next_event()? {
            match event {
                Event::Header(header) => {
                    self.header = Some(std::sync::Arc::unwrap_or_clone(header));
                }
                Event::Block { cid, bytes } => self.block(cid, &bytes),
                Event::Unknown { .. } => self.owe_block(),
                Event::Record(Record::Doc(doc)) => {
                    self.settle();
                    let index = self.collection(doc.collection_id);
                    self.collections[index].documents += 1;
                    self.current = Some(index);
                }
                Event::Record(Record::Coll(coll)) => {
                    self.settle();
                    self.current = Some(self.collection(coll.collection_id));
                }
                Event::Record(Record::State(StateRecord::Version(version))) => {
                    self.collection(version.collection_id);
                    self.versions
                        .insert(version.version_id.to_string(), version.collection_id);
                }
                Event::Record(_) => {}
                Event::Trailer { cid, record } => {
                    self.settle();
                    self.trailer = Some(cid);
                    self.trailer_record = Some(record);
                }
                Event::End => {}
            }
        }
        Ok(())
    }

    fn block(&mut self, cid: Cid, bytes: &[u8]) {
        let block = Block::from_dag_cbor(bytes).ok();
        if self.current.is_none() {
            if let Some(CrdtDelta::CollectionDefinition(definition)) = block.map(|b| b.delta) {
                if let Some(name) = definition.name {
                    self.names.push((cid, name));
                }
            }
            return;
        }
        let collection = block.as_ref().and_then(|block| {
            block
                .delta
                .collection_version_id()
                .and_then(|version| self.versions.get(version).copied())
        });
        self.owe_block();
        if let Some(id) = collection {
            let index = self.collection(id);
            self.collections[index].blocks += std::mem::take(&mut self.pending);
        }
    }

    /// Counts a block after the first record, owed the collection of the next
    /// block that names its version.
    fn owe_block(&mut self) {
        if self.current.is_some() {
            self.pending += 1;
        }
    }

    /// Counts the blocks still owed a collection toward the record before them.
    fn settle(&mut self) {
        if let Some(index) = self.current {
            self.collections[index].blocks += std::mem::take(&mut self.pending);
        }
    }

    fn collection(&mut self, id: Cid) -> usize {
        match self.collections.iter().position(|c| c.id == id) {
            Some(index) => index,
            None => {
                self.collections.push(InspectedCollection {
                    id,
                    name: None,
                    documents: 0,
                    blocks: 0,
                });
                self.collections.len() - 1
            }
        }
    }
}

impl fmt::Display for Inspection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let header = &self.header;
        writeln!(f, "format: {}.{}", header.major, header.minor)?;
        let kind = match header.kind {
            BackupKind::Full => "full",
            BackupKind::Incremental => "incremental",
        };
        writeln!(f, "kind: {kind}")?;
        writeln!(f, "created: {}", header.created)?;
        match header.collections.is_empty() {
            true => writeln!(f, "collections: all")?,
            false => writeln!(f, "collections: {}", header.collections.join(", "))?,
        }
        let parents: Vec<String> = header.parents.iter().map(Cid::to_string).collect();
        match parents.is_empty() {
            true => writeln!(f, "parents: none")?,
            false => writeln!(f, "parents: {}", parents.join(", "))?,
        }
        writeln!(f, "node: {}", header.node)?;
        for collection in &self.collections {
            let name = collection
                .name
                .clone()
                .unwrap_or_else(|| collection.id.to_string());
            writeln!(
                f,
                "collection {name} {}: {} documents, {} blocks",
                collection.id, collection.documents, collection.blocks
            )?;
        }
        writeln!(f, "frames: {}", self.frames)?;
        writeln!(f, "uncompressed: {} bytes", self.uncompressed)?;
        writeln!(f, "compressed: {} bytes", self.compressed)?;
        writeln!(f, "trailer: {}", self.trailer)?;
        match &self.sealed_by {
            Some(did) => write!(f, "sealed by: {did}"),
            None => write!(f, "sealed by: none"),
        }
    }
}
