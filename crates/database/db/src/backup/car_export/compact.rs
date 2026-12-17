//! `defradb backup compact` (`defra.backup.car.compact`): one full backup
//! holding everything a chain holds, with no node running.
//!
//! The files are checked as `defra.backup.car.verify.chain` checks them, then
//! read oldest file first, a frame at a time and never whole. A document's
//! entry takes the heads the newest file naming it gives it, and the blocks
//! every file of the chain wrote for it, each once, in the order the files
//! wrote them: the full backup's first, then each incremental's new ones, which
//! follows the blocks it links. A document only an earlier file names is
//! inherited: the chain's state is the last entry for it, not the newest file's
//! entries alone. A collection's entry and blocks are gathered the same way,
//! and the newest file's prelude (definitions, versions, policies and lenses)
//! and relationships are written as it has them. A chunk document's delete
//! follows every document, as the format puts it, and only when the chain left
//! the document at it.
//!
//! Memory: the chain's block index (a CID to a scratch file offset and length,
//! no bytes), one CID a block the chain holds, and one entry a document and a
//! collection. The blocks and the files are never held whole.
//!
//! The scratch file is unnamed: a compaction reads plaintext encryption keys
//! out of an encrypted chain, and a name on disk would outlive a process that
//! died mid-gather (`defra.backup.car.compact`). Its output is plaintext, so a
//! chain that holds a key is refused unless the caller asks for one
//! (`defra.backup.car.compact`).

use std::path::PathBuf;

use car::{ArchiveWriter, BackupKind, Event, HeaderRecord, Record, WriterOptions};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, DocumentStatus, Encryption};
use rapidhash::{RapidHashMap, RapidHashSet};

use super::chain::{self, ChainHeader, ChainInput};
use super::emit::Emit;
use super::file_chain::{read_headers, validate_replay, FileCursor};
use crate::backup::BackupError;

/// Compacts the chain `paths` into one full backup, written to `out` as it is
/// produced, and returns its trailer CID.
///
/// `include_keys` is the caller's consent to write the chain's encryption keys
/// into the plaintext file it makes: without it, a chain holding one is
/// refused before the output's first byte (`defra.backup.car.compact`).
pub async fn compact(
    paths: &[PathBuf],
    identities: Option<crate::backup::Identities>,
    include_keys: bool,
    out: &mut dyn Emit,
) -> crate::Result<Cid> {
    let headers = read_headers(paths, identities.as_ref()).await?;
    let sources = super::file_chain::file_sources(paths, &headers, identities.clone());
    let input = ChainInput::new(headers, sources);
    let base = input
        .headers
        .first()
        .ok_or_else(|| BackupError::Corrupt("compacting an empty chain".to_owned()))?;
    chain::check(&input, &base.collections, &base.node)?;
    let mut spool = Spool::default();
    let gathered = gather(&input.headers, paths, identities, include_keys, &mut spool).await?;
    write(gathered, &input, &mut spool, out).await
}

/// One item of a file's prelude or of its relationships, in its order.
enum Item {
    Record(Record),
    Block(Cid),
}

/// The blocks a chain holds, on a scratch file, by CID.
///
/// The file is read and written through nuclei's handle, so no call blocks the
/// thread it runs on: a compact runs inside an export's worker, and the house
/// rule is that nothing blocks one.
///
/// The file has no name: a compaction decrypts a chain's encryption keys into
/// it, and an unnamed file cannot be left behind by a process that died with
/// it open (`defra.backup.car.compact`).
#[derive(Default)]
struct Spool {
    file: Option<nuclei::Handle<std::fs::File>>,
    offsets: RapidHashMap<Cid, (u64, u64)>,
    length: u64,
}

impl Spool {
    /// Copies the block `cid` with `bytes` to the spool, unless it holds it.
    async fn keep(&mut self, cid: Cid, bytes: &[u8]) -> crate::Result<()> {
        if self.offsets.contains_key(&cid) {
            return Ok(());
        }
        let len = bytes.len() as u64;
        let offset = self.length;
        self.file()
            .await?
            .write_all_at(bytes, offset)
            .await
            .map_err(corrupt)?;
        self.offsets.insert(cid, (offset, len));
        self.length += len;
        Ok(())
    }

    /// The scratch file, made when the first block is kept.
    async fn file(&mut self) -> crate::Result<&mut nuclei::Handle<std::fs::File>> {
        if self.file.is_none() {
            // Read and write: the blocks are written as they arrive and read
            // back to order them, so the handle is opened for both
            // (`defra.backup.car.compact`).
            let unnamed = tempfile::tempfile().map_err(corrupt)?;
            let file = nuclei::Handle::new(unnamed).map_err(corrupt)?;
            self.file = Some(file);
        }
        self.file
            .as_mut()
            .ok_or_else(|| corrupt(std::io::Error::other("compacting a chain: no scratch file")))
    }

    /// Whether the spool holds the block `cid`.
    fn holds(&self, cid: &Cid) -> bool {
        self.offsets.contains_key(cid)
    }

    /// Reads the block `cid` back from the spool.
    async fn block(&mut self, cid: &Cid) -> crate::Result<Option<Vec<u8>>> {
        let Some((offset, len)) = self.offsets.get(cid).copied() else {
            return Ok(None);
        };
        let mut bytes = Vec::with_capacity(len as usize);
        let mut read = 0u64;
        while read < len {
            let (got, piece) = self
                .file()
                .await?
                .read_at_owned(Vec::with_capacity((len - read) as usize), offset + read)
                .await;
            got.map_err(corrupt)?;
            if piece.is_empty() {
                return Err(corrupt(std::io::Error::other(
                    "compacting a chain: the scratch file ended early",
                )));
            }
            read += piece.len() as u64;
            bytes.extend_from_slice(&piece);
        }
        bytes.truncate(len as usize);
        Ok(Some(bytes))
    }
}

fn corrupt(error: std::io::Error) -> crate::Error {
    BackupError::Corrupt(format!("compacting a chain: {error}")).into()
}

/// A document the chain holds.
struct CompactDoc {
    /// Its DocID: what the compacted file's entries are ordered by, since a
    /// compacted chain may parent an incremental
    /// (`defra.backup.car.incremental.contents`).
    doc_id: String,
    /// The DocID its entry named, when its genesis does not name it: a chunk
    /// document's, kept for the compacted entry (`defra.backup.car.format`).
    named: Option<String>,
    /// Whether it is a chunk document: the format writes every chunk document
    /// before every other (`defra.backup.car.format.order`).
    chunk: bool,
    genesis: Cid,
    collection_id: Cid,
    heads: Vec<Cid>,
    /// Its blocks, each once and in the order the files wrote them.
    blocks: Vec<Cid>,
    /// The same CIDs, for membership: a document's blocks can run long, and a
    /// scan a block would be quadratic in its length.
    held: RapidHashSet<Cid>,
}

/// A collection the chain holds.
struct CompactColl {
    collection_id: Cid,
    heads: Vec<Cid>,
    blocks: Vec<Cid>,
    /// The same CIDs, for membership.
    held: RapidHashSet<Cid>,
}

/// What the chain holds, its blocks spooled.
struct Gathered {
    prelude: Vec<Item>,
    relationships: Vec<Item>,
    documents: Vec<CompactDoc>,
    collections: Vec<CompactColl>,
    /// The composites that delete a chunk document, each once and in the order
    /// the chain wrote them: the ones a document's final heads leave it at are
    /// written in the chunk-delete section, after every document, and one a
    /// later block of its document links is written before that block instead
    /// (`defra.backup.car.format.order`).
    deletes: Vec<Cid>,
    /// Every block the chain holds, each once: a record naming a head the
    /// compacted file would not hold is refused before it is written
    /// (`defra.backup.car.compact`).
    held: RapidHashSet<Cid>,
    /// The chunk deletes, for membership.
    deleted: RapidHashSet<Cid>,
}

/// What the blocks of a file gathered so far belong to.
#[derive(Clone, Copy)]
enum Holding {
    /// The prelude: only the newest file's is written.
    Prelude,
    Doc(usize),
    Coll(usize),
}

/// Reads every file of the chain, oldest first, merging its entries and
/// spooling its blocks as they arrive: a block's bytes go to the scratch file
/// and only its CID is held, by the entry it belongs to.
async fn gather(
    headers: &[ChainHeader],
    paths: &[PathBuf],
    identities: Option<crate::backup::Identities>,
    include_keys: bool,
    spool: &mut Spool,
) -> crate::Result<Gathered> {
    let mut gathered = Gathered {
        prelude: Vec::new(),
        relationships: Vec::new(),
        documents: Vec::new(),
        collections: Vec::new(),
        deletes: Vec::new(),
        held: RapidHashSet::default(),
        deleted: RapidHashSet::default(),
    };
    let mut docs: RapidHashMap<Cid, usize> = RapidHashMap::default();
    let mut colls: RapidHashMap<Cid, usize> = RapidHashMap::default();
    // Every block the chain wrote so far, in the order it wrote them: a block
    // names only one before it, as a reader requires.
    let mut seen: RapidHashSet<Cid> = RapidHashSet::default();
    let last = paths.len().saturating_sub(1);
    for (position, path) in paths.iter().enumerate() {
        let newest = position == last;
        let expected = headers.get(position).map(|header| header.trailer);
        validate_replay(path, expected, identities.as_ref()).await?;
        let mut file = FileCursor::open(path, identities.as_ref()).await?;
        let mut holding = Holding::Prelude;
        let mut body = false;
        while let Some(event) = file.next().await? {
            let record = match event {
                Event::Block { cid, bytes } => {
                    // The compaction's output is plaintext, and an encryption
                    // block is a document's key: written without the caller
                    // asking for keys, it would put plaintext keys in an
                    // ordinary archive (`defra.backup.car.compact`).
                    if !include_keys && is_encryption(&bytes) {
                        return Err(BackupError::PlaintextKeys.into());
                    }
                    // A block naming one the chain has not written would make a
                    // file a reader refuses as unknown, which the chain's own
                    // files may do only before the compact
                    // (`defra.backup.car.compact`, `defra.backup.car.format.order`).
                    let links = crate::backup::links_of(&cid, &bytes)?;
                    for named in &links {
                        if !seen.contains(named) {
                            return Err(BackupError::UnknownLink(Box::new((cid, *named))).into());
                        }
                    }
                    // The blocks after a record belong to it: its document's or
                    // collection's, the prelude's, and after every document, a
                    // chunk document's delete, which is keyed by the document it
                    // deletes rather than by the last one written.
                    spool.keep(cid, &bytes).await?;
                    seen.insert(cid);
                    gathered.held.insert(cid);
                    // A chunk delete a later block of its document links is
                    // written with that document, before the block that links
                    // it: the chunk-delete section holds the deletes nothing
                    // links, and a block written before the delete it names
                    // would make a reader refuse the file as unknown
                    // (`defra.backup.car.format.order`).
                    if let Holding::Doc(index) = holding {
                        for named in links {
                            if !gathered.deleted.contains(&named) {
                                continue;
                            }
                            let doc = &mut gathered.documents[index];
                            if doc.held.insert(named) {
                                doc.blocks.push(named);
                            }
                        }
                    }
                    keep(&mut gathered, holding, newest, cid, &bytes);
                    continue;
                }
                Event::Record(record) => record,
                Event::Header(_) | Event::Trailer { .. } | Event::End | Event::Unknown { .. } => {
                    continue
                }
            };
            match record {
                Record::Header(_) | Record::Trailer(_) => {}
                // A relationship record closes a file and is judged by its
                // kind, not its place (`defra.backup.car.format.order`).
                Record::State(state @ car::StateRecord::Relationship(_)) => {
                    if newest {
                        gathered
                            .relationships
                            .push(Item::Record(Record::State(state)));
                    }
                }
                Record::State(state) => {
                    if !body && newest {
                        gathered.prelude.push(Item::Record(Record::State(state)));
                    }
                }
                Record::Doc(doc) => {
                    body = true;
                    let doc_id = doc
                        .doc_id
                        .clone()
                        .unwrap_or_else(|| crate::block::builder::derive_doc_id(&doc.genesis));
                    let index = match docs.get(&doc.genesis).copied() {
                        Some(index) => {
                            gathered.documents[index].heads = doc.heads;
                            index
                        }
                        None => {
                            docs.insert(doc.genesis, gathered.documents.len());
                            gathered.documents.push(CompactDoc {
                                doc_id,
                                genesis: doc.genesis,
                                collection_id: doc.collection_id,
                                heads: doc.heads,
                                named: doc.doc_id.clone(),
                                chunk: doc.doc_id.is_some(),
                                blocks: Vec::new(),
                                held: RapidHashSet::default(),
                            });
                            gathered.documents.len() - 1
                        }
                    };
                    holding = Holding::Doc(index);
                }
                Record::Coll(coll) => {
                    body = true;
                    let index = match colls.get(&coll.collection_id).copied() {
                        Some(index) => {
                            gathered.collections[index].heads = coll.heads;
                            index
                        }
                        None => {
                            colls.insert(coll.collection_id, gathered.collections.len());
                            gathered.collections.push(CompactColl {
                                collection_id: coll.collection_id,
                                heads: coll.heads,
                                blocks: Vec::new(),
                                held: RapidHashSet::default(),
                            });
                            gathered.collections.len() - 1
                        }
                    };
                    holding = Holding::Coll(index);
                }
            }
        }
    }
    Ok(gathered)
}

/// Keeps the spooled block `cid` by what it belongs to: a prelude block by the
/// newest file's items, a document's or collection's in it, each once, and a
/// chunk document's delete apart, to be written after every document.
fn keep(gathered: &mut Gathered, holding: Holding, newest: bool, cid: Cid, bytes: &[u8]) {
    match holding {
        Holding::Prelude => {
            if newest {
                gathered.prelude.push(Item::Block(cid));
            }
        }
        Holding::Doc(index) => {
            // A chunk document's delete is written after every document, as
            // the format puts it: the chunk pass writes none of the document's
            // blocks, and the delete links them, so it comes after
            // (`defra.backup.car.format.order`).
            //
            // Every other document's delete stays where the files wrote it. A
            // document left deleted has its delete among its heads, and one a
            // resurrection sits on has it as an ancestor of the head: written
            // apart it would come after the block that links it, and the file
            // would name a block it does not hold yet.
            if gathered.documents[index].chunk && deletes(bytes) {
                if gathered.deleted.insert(cid) {
                    gathered.deletes.push(cid);
                }
                return;
            }
            let doc = &mut gathered.documents[index];
            if doc.held.insert(cid) {
                doc.blocks.push(cid);
            }
        }
        Holding::Coll(index) => {
            let coll = &mut gathered.collections[index];
            if coll.held.insert(cid) {
                coll.blocks.push(cid);
            }
        }
    }
}

/// Whether the block `bytes` is an encryption block: a document's key.
fn is_encryption(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes).is_err() && Encryption::from_dag_cbor(bytes).is_ok()
}

/// Whether the block `bytes` is a composite that deletes its document.
fn deletes(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes).is_ok_and(|block| {
        matches!(
            &block.delta,
            CrdtDelta::Composite(delta) if delta.status == DocumentStatus::Deleted as u8
        )
    })
}

/// Writes the gathered chain as one full backup.
async fn write(
    gathered: Gathered,
    input: &ChainInput,
    spool: &mut Spool,
    out: &mut dyn Emit,
) -> crate::Result<Cid> {
    let mut writer = ArchiveWriter::new(WriterOptions::default()).map_err(BackupError::from)?;
    let base = input.headers.first();
    let header = HeaderRecord::new(
        BackupKind::Full,
        now_ms(),
        base.map(|base| base.collections.clone())
            .unwrap_or_default(),
        base.map(|base| base.node.clone()).unwrap_or_default(),
        Vec::new(),
    );
    emit(out, writer.header(&header).map_err(BackupError::from)?).await?;
    for item in &gathered.prelude {
        write_item(spool, item, &mut writer, out).await?;
    }
    // The format puts every chunk document first and the others after
    // (`defra.backup.car.format.order`), and a file's entries ascend by DocID
    // within a part, so a compacted chain can parent an incremental: the merge
    // reads a chain's files one part at a time
    // (`defra.backup.car.incremental.contents`).
    // A block is written once, with its signature: a signature the blocks lists
    // hold is written by the block it signs, and skipped there
    // (`defra.backup.car.format.order`).
    let mut written: RapidHashSet<Cid> = RapidHashSet::default();
    let mut ordered: Vec<&CompactDoc> = gathered.documents.iter().collect();
    ordered.sort_by(|left, right| {
        let (left_chunk, right_chunk) = (left.chunk, right.chunk);
        right_chunk
            .cmp(&left_chunk)
            .then_with(|| left.doc_id.cmp(&right.doc_id))
    });
    for doc in ordered {
        for head in &doc.heads {
            if !gathered.held.contains(head) {
                return Err(BackupError::MissingHead(*head).into());
            }
        }
        let record = Record::Doc(car::DocRecord::new(
            doc.genesis,
            doc.collection_id,
            doc.heads.clone(),
            doc.named.clone(),
        ));
        emit(out, writer.record(&record).map_err(BackupError::from)?).await?;
        for cid in &doc.blocks {
            write_signed(spool, cid, &mut writer, out, &mut written).await?;
        }
    }
    // A chunk document's delete is written when a document's final heads reach
    // it: one the document was left at, or one a resurrection sits on. A delete
    // no head reaches is not the chain's.
    let reached = reachable_deletes(spool, &gathered).await?;
    for cid in &gathered.deletes {
        if !reached.contains(cid) {
            continue;
        }
        write_signed(spool, cid, &mut writer, out, &mut written).await?;
    }
    for coll in &gathered.collections {
        for head in &coll.heads {
            if !gathered.held.contains(head) {
                return Err(BackupError::MissingHead(*head).into());
            }
        }
        let record = Record::Coll(car::CollRecord::new(coll.collection_id, coll.heads.clone()));
        emit(out, writer.record(&record).map_err(BackupError::from)?).await?;
        for cid in &coll.blocks {
            write_signed(spool, cid, &mut writer, out, &mut written).await?;
        }
    }
    for item in &gathered.relationships {
        write_item(spool, item, &mut writer, out).await?;
    }
    let finish = writer.finish().map_err(BackupError::from)?;
    emit(out, finish.chunks).await?;
    Ok(finish.trailer)
}

/// The deletes the documents' final heads reach, following every link from a
/// head, heads included: a deleted document's heads are its delete, and a
/// resurrection's heads reach the delete it sits on.
async fn reachable_deletes(
    spool: &mut Spool,
    gathered: &Gathered,
) -> crate::Result<RapidHashSet<Cid>> {
    let wanted: RapidHashSet<Cid> = gathered.deletes.iter().copied().collect();
    let mut reached = RapidHashSet::default();
    if wanted.is_empty() {
        return Ok(reached);
    }
    let mut seen: RapidHashSet<Cid> = RapidHashSet::default();
    let mut pending: Vec<Cid> = gathered
        .documents
        .iter()
        .flat_map(|doc| doc.heads.iter().copied())
        .collect();
    while let Some(cid) = pending.pop() {
        if !seen.insert(cid) {
            continue;
        }
        if wanted.contains(&cid) {
            reached.insert(cid);
            if reached.len() == wanted.len() {
                break;
            }
        }
        let Some(bytes) = spool.block(&cid).await? else {
            return Err(BackupError::MissingBlock(cid).into());
        };
        let block = Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(cid))?;
        pending.extend(block.all_links());
    }
    Ok(reached)
}

async fn write_item(
    spool: &mut Spool,
    item: &Item,
    writer: &mut ArchiveWriter,
    out: &mut dyn Emit,
) -> crate::Result<()> {
    match item {
        Item::Record(record) => {
            emit(out, writer.record(record).map_err(BackupError::from)?).await?;
            Ok(())
        }
        Item::Block(cid) => write_block(spool, cid, writer, out).await,
    }
}

async fn emit(out: &mut dyn Emit, chunks: Vec<Vec<u8>>) -> crate::Result<()> {
    for chunk in chunks {
        out.write(&chunk).await?;
    }
    Ok(())
}

/// Writes the block `cid` with its signature before it, as the format puts a
/// block's signature after the block it signs and before the next: one the
/// spool holds is written, the delete it signs then the delete, in order.
async fn write_signed(
    spool: &mut Spool,
    cid: &Cid,
    writer: &mut ArchiveWriter,
    out: &mut dyn Emit,
    written: &mut RapidHashSet<Cid>,
) -> crate::Result<()> {
    if !written.insert(*cid) {
        return Ok(());
    }
    let bytes = spool
        .block(cid)
        .await?
        .ok_or_else(|| BackupError::Corrupt(format!("compacting a chain: no block {cid}")))?;
    // A block this version does not read as a `Block` has no signature field to
    // put before it: an encryption block is a document's key, and it is written
    // where the chain wrote it (`defra.backup.car.compact`).
    if let Ok(block) = Block::from_dag_cbor(&bytes) {
        if let Some(signature) = block.signature {
            if spool.holds(&signature) && written.insert(signature) {
                write_block(spool, &signature, writer, out).await?;
            }
        }
    }
    write_block(spool, cid, writer, out).await
}

/// Writes the block `cid` from the spool through `writer`.
async fn write_block(
    spool: &mut Spool,
    cid: &Cid,
    writer: &mut ArchiveWriter,
    out: &mut dyn Emit,
) -> crate::Result<()> {
    let Some(bytes) = spool.block(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    emit(out, writer.block(cid, &bytes).map_err(BackupError::from)?).await
}

/// The time now, in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A minimal full backup file whose header and trailer differ by `created`.
    fn archive(created: u64) -> Vec<u8> {
        let mut writer = ArchiveWriter::new(WriterOptions::default()).unwrap();
        let header = HeaderRecord::new(
            BackupKind::Full,
            created,
            Vec::new(),
            "peer".to_owned(),
            Vec::new(),
        );
        let mut file = writer.header(&header).unwrap().concat();
        file.extend(writer.finish().unwrap().chunks.concat());
        file
    }

    /// A parent replaced after its headers were validated is refused before
    /// compaction gathers its records (`defra.backup.car.incremental`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.incremental")]
    fn a_replaced_parent_is_refused_by_a_compaction_gather() {
        workers::block_on(async {
            let directory = tempfile::tempdir().unwrap();
            let path = directory.path().join("parent.car");
            std::fs::write(&path, archive(1)).unwrap();
            let headers = read_headers(std::slice::from_ref(&path), None)
                .await
                .unwrap();
            let expected = headers[0].trailer;
            std::fs::write(&path, archive(2)).unwrap();
            let actual = read_headers(std::slice::from_ref(&path), None)
                .await
                .unwrap()[0]
                .trailer;
            let error = match gather(
                &headers,
                std::slice::from_ref(&path),
                None,
                true,
                &mut Spool::default(),
            )
            .await
            {
                Ok(_) => panic!("a parent replaced after its header was validated was replayed"),
                Err(error) => error.to_string(),
            };
            assert_eq!(
                error,
                format!(
                    "backup trailer is {actual}, not the validated parent's trailer {expected}"
                )
            );
        })
        .unwrap();
    }
}
