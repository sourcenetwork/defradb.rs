//! A backup file restored as its events arrive, in file order
//! (`defra.backup.car.format.order`).
//!
//! The header comes first. Definition blocks and the version and policy
//! records follow and are held until the first record after them, up to
//! [`PRELUDE_BYTES`] and [`PRELUDE_RECORDS`]: then policies are stored (a
//! policy the node holds with another body, or a collection name the node
//! gives another collection, refused there, before anything is written:
//! `defra.backup.car.import.populated`), definitions merged and versions
//! activated with their indexes. Lens records and their blocks set the
//! migrations. Each document's record names its genesis and heads; its
//! blocks follow and are stored as they arrive. Once the next record comes
//! the document is pending, and pending documents merge a batch at a time:
//! their blocks stored, their heads merged, then what they applied marked
//! merged ([`batch`]).
//! A head the file holds only later, a chunk's delete, is merged when it
//! arrives, once the documents before it are merged. Collection records and
//! relationships close the file, and once its trailer and seek table check
//! out the import is recorded.
//!
//! Memory: the import holds the prelude (bounded), one store write of
//! blocks and keys ([`PUT_BYTES`]), the heads of one batch
//! ([`batch::BATCH_DOCUMENTS`] documents), signatures whose block has not
//! come ([`SIGNATURES`]), the heads named but not yet held ([`AWAITED`]),
//! the `@branchable` collections its version records name and one batch of
//! relationships; a file past a bound is refused, and so is a collection
//! record for a collection those records do not hold as `@branchable`.
//!
//! Merged marks (`proofs/tla/BackupRestoreResume.tla`): every block of the
//! body is stored in the node's unmerged set and marked merged only once the
//! head that applies it is merged (`defra.backup.car.import.resume`), so a
//! block a refused, failed or cut-short run leaves is one the node still
//! takes from a peer: peer-to-peer sync merges a block the node holds
//! unmerged and passes over a merged one. Each block is stored pending: its
//! to-merge mark names the import, and the governance sweep, which re-drives
//! that set's governed composites as a peer's merge and forwards them, passes
//! over it (`defra.backup.car.import.local`, `crate::backup::pending`);
//! merging the block removes the mark. A run merges every head again: one the node applied
//! applies nothing, and the walk that marks merged stops at it. A store write of a block
//! the node holds changes nothing. A recorded backup applies nothing. Heads
//! merge a batch of documents at a time (`proofs/tla/BackupRestoreBatch.tla`,
//! [`batch`]). A batch writes the marks of what it created with the blocks it
//! stores before it merges, and the marks a document's merge adds, that the
//! backup created it, in a write right after: a relationship on the document,
//! which comes after it in the file, is stored only once the mark is
//! (`defra.backup.car.import.access_control`).

use std::sync::Arc;

use blockstore::{Blockstore, DefraBlockstore};
use car::record::{LensState, PolicyState, RelationshipState, StateRecord, VersionState};
use car::{ArchiveReader, BackupKind, Event, HeaderRecord, ReaderOptions, Record};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, Encryption, Signature};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use defra_core::RequestContext;
use rapidhash::{HashMapExt, HashSetExt, RapidHashMap, RapidHashSet};
use storage::corekv::Key as _;
use storage::keys::blockstore::{BlockstoreKey, ToMergeIndexKey};
use storage::stores::blockstore::{import_marker_value, marker_imported, marker_time, now_unix};

use super::held::ImportMerges;
use super::report::ImportReport;
use super::state::Restored;
use super::{record, state};
use crate::backup::{BackupError, ChainError};
use crate::merge::{DbMergeHandler, MergeError};
use crate::DB;

mod batch;

/// Bytes held for one store write at most, each block counted with
/// [`HELD_BLOCK`] for its CID and entry besides its bytes.
const PUT_BYTES: usize = 4 << 20;
/// Bytes a held block costs beyond its own.
const HELD_BLOCK: usize = 64;
/// Blocks marked merged in one transaction at most.
const MARK_BLOCKS: usize = 4096;
/// Relationships written in one transaction at most.
const RELATIONSHIPS: usize = 64;
/// Bytes of definition blocks and policy bodies the prelude holds at most: a
/// real prelude is definitions, a few kilobytes a collection.
const PRELUDE_BYTES: usize = 32 << 20;
/// Version, policy and lens records the prelude holds at most.
const PRELUDE_RECORDS: usize = 1 << 16;
/// Signatures held at most whose block has not come: an export writes each
/// signature just before its block.
const SIGNATURES: usize = 4096;
/// Heads held at most that a record named and the file has not held yet:
/// in an export, one per chunk whose delete comes at the end.
const AWAITED: usize = 1 << 20;

/// Where the file is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Before the header.
    Header,
    /// Definitions, versions and policies, held until they are checked.
    Prelude,
    /// Lens records and their blocks.
    Lenses,
    /// Documents, collections and relationships.
    Body,
}

/// The document or collection whose blocks are arriving.
struct Span {
    collection_id: String,
    /// The genesis block, for a document; none for a collection.
    genesis: Option<Cid>,
    heads: Vec<Cid>,
    /// The document is one this backup created on the node, in this run or
    /// an earlier one: it writes its created marks, and its single head may
    /// share a merge transaction with its neighbours' ([`batch`]). Whether
    /// its relationships are restored is the store's to decide, by those
    /// marks (`state::store_relationships`). One the node held before merges
    /// through the same handler, judged by no document access control
    /// (`defra.backup.car.import.admin`), and each merge of it decides again,
    /// in its own transaction, whether the node still holds it
    /// (`held::ImportMerges`): a purge since its record arrived makes that
    /// merge mark it created (`defra.backup.car.import.populated`).
    created: bool,
    /// Where the span is in the file, before every later span.
    place: u64,
}

/// The document or collection a head the file holds later belongs to.
struct Owner {
    doc_id: String,
    collection_id: String,
    created: bool,
    /// Where the span that named the head is in the file, before every later
    /// span.
    place: u64,
}

/// A relationship's five fields, for membership: two records are one
/// relationship when each field is equal, and a file's set is looked up, not
/// scanned (`defra.backup.car.format.state`).
#[derive(PartialEq, Eq, Hash)]
struct RelationshipKey<'a> {
    policy: &'a str,
    resource: &'a str,
    object: &'a str,
    relation: &'a str,
    subject: &'a str,
}

impl<'a> RelationshipKey<'a> {
    fn of(relationship: &'a RelationshipState) -> Self {
        Self {
            policy: &relationship.policy,
            resource: &relationship.resource,
            object: &relationship.object,
            relation: &relationship.relation,
            subject: &relationship.subject,
        }
    }
}

/// One import's progress through its file.
pub(super) struct Restore {
    database: Arc<DB>,
    /// Stores blocks marked unmerged until they are marked merged: the
    /// definitions and every block of the body.
    blockstore: Arc<DefraBlockstore>,
    /// Stores blocks as merged: the lens blocks.
    plain: DefraBlockstore,
    /// A handler of the restore's own, with no peer, key service, re-drive
    /// or document access control check, for every document and collection:
    /// node access control alone decides an import
    /// (`defra.backup.car.import.admin`).
    handler: DbMergeHandler,
    /// What each of the handler's merges checks and decides in its own
    /// transaction: the caller's `backup-import`, and whether a document the
    /// node held when its record arrived still is one.
    merges: Arc<ImportMerges>,
    /// The caller, whose `backup-import` permission each write transaction
    /// checks again.
    caller: RequestContext,
    /// The identity a collection version's activation and its lenses run as:
    /// the node's, or the caller's on a store that holds no node identity
    /// (`state::node_context`).
    context: RequestContext,
    reader: ArchiveReader,
    stage: Stage,
    /// The trailer this backup's import was recorded with: the backup was
    /// imported whole before, and nothing is applied.
    recorded: Option<Cid>,
    header: Option<Cid>,
    trailer: Option<Cid>,
    /// The node that made the backup, the restored blocks' creator.
    creator: String,
    definitions: Vec<(Cid, Vec<u8>)>,
    versions: Vec<VersionState>,
    /// The `@branchable` collections the backup's version records name: the
    /// only collections a collection record or a relationship record may
    /// name. A set, so a file naming one again and again holds one place;
    /// bounded by the prelude's record bound.
    branchable: RapidHashSet<Cid>,
    /// The relationships the chain's files held, as the imports recorded them.
    chain_relationships: Vec<RelationshipState>,
    /// The headers of the chain's files before this one: the documents they
    /// created are this chain's too (`defra.backup.car.import.access_control`).
    chain_headers: Vec<Cid>,
    /// This file's relationships the import stored, on what its imports
    /// created: what its import records.
    held_relationships: Vec<RelationshipState>,
    /// This file's relationships the import accepted or skipped: not
    /// recorded, the node's own, but held by the file, so its child revokes
    /// none of them.
    unrecorded_relationships: Vec<RelationshipState>,
    /// What the import tells its caller once it is recorded.
    report: ImportReport,
    /// The DocIDs of this file's documents whose genesis another caller's
    /// import of the file or its chain marked created: a relationship on one
    /// is forged as far as this caller goes, though that import was cut off
    /// before it marked the DocID (`defra.backup.car.import.access_control`).
    /// Only such documents, so as many as the file names at most.
    foreign: RapidHashSet<String>,
    /// The relationships this file's import removes, moved with the completion
    /// that records it (`defra.backup.car.format.state`).
    revocations: Vec<(String, zanzibar::types::Relationship)>,
    policies: Vec<PolicyState>,
    lenses: Vec<LensState>,
    /// Bytes and records of the prelude held.
    prelude_bytes: usize,
    prelude_records: usize,
    /// Signatures whose block has not arrived.
    signatures: RapidHashMap<Cid, Signature>,
    /// Blocks waiting for one store write.
    puts: Vec<(Cid, Vec<u8>)>,
    /// The CIDs of `puts`, as `holds` asks.
    put_cids: RapidHashSet<Cid>,
    /// Encryption blocks waiting for that write.
    keys: Vec<(Cid, Vec<u8>)>,
    put_bytes: usize,
    /// Marks of what this backup created, and the pending marks of the
    /// blocks held, waiting for that write.
    marks: Vec<Vec<u8>>,
    span: Option<Span>,
    /// Documents whose span ended, to merge when their batch settles.
    pending: Vec<Span>,
    /// The heads the pending documents name.
    pending_heads: RapidHashSet<Cid>,
    /// How many heads the pending documents name, in all: what
    /// [`batch::BATCH_HEADS`] bounds, except for one record's heads alone.
    pending_head_count: usize,
    /// Heads a shared transaction deferred, to merge one by one once it
    /// committed and the runs before them ended.
    deferred: Vec<batch::DeferredHead>,
    /// The place in the file of the next span: every span gets one higher
    /// than the span before it, so the earliest failure in file order
    /// answers (`defra.backup.car.import`).
    next_place: u64,
    /// Documents this backup creates, whose mark is published once one of
    /// their heads merges: a document no head of which merges is not created,
    /// and a relationship on it is not restored.
    creating: RapidHashSet<String>,
    /// Heads a record named that the file had not held by its span's end.
    awaited: RapidHashMap<Cid, Owner>,
    /// Bytes of a batch's held heads at most, between merges: a test sets it
    /// small so one record fills a batch without holding megabytes.
    #[cfg(test)]
    batch_bytes: usize,
    /// The most heads this import held for one batch, its bytes, and how
    /// many of those a batch merge drained before its last record: what the
    /// mid-span drain is tested by.
    #[cfg(test)]
    peak_held: usize,
    #[cfg(test)]
    peak_merges: usize,
    relationships: Vec<RelationshipState>,
    local_acp: bool,
}

impl Restore {
    pub(super) fn new(caller: &RequestContext, database: &Arc<DB>) -> crate::Result<Self> {
        let store = || {
            DefraBlockstore::new(Arc::clone(database.store()), true)
                .with_max_txn_retries(database.options().max_txn_retries())
                .placed_on(database.pool())
        };
        let blockstore = Arc::new(store());
        let plain = DefraBlockstore::new(Arc::clone(database.store()), false)
            .with_max_txn_retries(database.options().max_txn_retries())
            .placed_on(database.pool());
        // Every merge this restore makes is its own write, and checks in its
        // transaction that the caller may still import
        // (`defra.backup.car.import`): a `backup-import` revoked mid-import
        // commits no document after it.
        let merges = Arc::new(ImportMerges::new(caller.clone()));
        Ok(Self {
            handler: DbMergeHandler::new_with_max_merge_depth(
                Arc::clone(database),
                Arc::clone(&blockstore),
                database.options().max_merge_depth(),
            )
            .with_import(Arc::clone(&merges) as Arc<dyn crate::merge::ImportWrite>),
            merges,
            caller: caller.clone(),
            context: state::node_context(database, caller),
            local_acp: state::local_acp(database),
            database: Arc::clone(database),
            blockstore,
            plain,
            reader: ArchiveReader::new(ReaderOptions::default()).map_err(BackupError::from)?,
            stage: Stage::Header,
            recorded: None,
            header: None,
            trailer: None,
            creator: String::new(),
            definitions: Vec::new(),
            versions: Vec::new(),
            branchable: RapidHashSet::default(),
            policies: Vec::new(),
            lenses: Vec::new(),
            prelude_bytes: 0,
            prelude_records: 0,
            signatures: RapidHashMap::new(),
            puts: Vec::new(),
            put_cids: RapidHashSet::new(),
            keys: Vec::new(),
            put_bytes: 0,
            marks: Vec::new(),
            span: None,
            pending: Vec::new(),
            pending_heads: RapidHashSet::new(),
            pending_head_count: 0,
            deferred: Vec::new(),
            next_place: 0,
            creating: RapidHashSet::new(),
            awaited: RapidHashMap::new(),
            #[cfg(test)]
            batch_bytes: batch::BATCH_BYTES,
            #[cfg(test)]
            peak_held: 0,
            #[cfg(test)]
            peak_merges: 0,
            relationships: Vec::new(),
            chain_relationships: Vec::new(),
            chain_headers: Vec::new(),
            held_relationships: Vec::new(),
            unrecorded_relationships: Vec::new(),
            report: ImportReport::default(),
            foreign: RapidHashSet::new(),
            revocations: Vec::new(),
        })
    }

    /// Restores the next bytes of the file, of any length: the reader takes
    /// them a frame's room at a time, each frame's events applied before the
    /// next is read.
    pub(super) async fn feed(&mut self, bytes: &[u8]) -> crate::Result<()> {
        match self.feed_frames(bytes).await {
            Err(error) => Err(self.stopped(error).await),
            fed => fed,
        }
    }

    async fn feed_frames(&mut self, mut bytes: &[u8]) -> crate::Result<()> {
        while !bytes.is_empty() {
            let room = crate::backup::car_check::take(self.reader.input_room(), bytes.len());
            let (now, rest) = bytes.split_at(room);
            self.reader.feed(now).map_err(BackupError::from)?;
            self.drain().await?;
            bytes = rest;
        }
        Ok(())
    }

    /// Restores the end of the file and records the import: its report. A
    /// backup the node had recorded applies nothing, so it skips nothing.
    pub(super) async fn end(mut self) -> crate::Result<ImportReport> {
        self.reader.end();
        if let Err(error) = self.drain().await {
            return Err(self.stopped(error).await);
        }
        let (Some(header), Some(trailer)) = (self.header, self.trailer) else {
            let truncated = BackupError::Archive(car::Error::Truncated).into();
            return Err(self.stopped(truncated).await);
        };
        if self.recorded.is_some() {
            return Ok(ImportReport::default());
        }
        let revocations = std::mem::take(&mut self.revocations);
        record::record(
            &self.caller,
            &self.database,
            header,
            trailer,
            &self.chain_headers,
            &self.held_relationships,
            &revocations,
        )
        .await?;
        Ok(self.report)
    }

    /// Stops an upload its sender aborted: settles the documents whose
    /// records ended, records nothing, and ends the import with its error.
    pub(super) async fn abort(mut self) -> crate::Error {
        self.settle_pending().await;
        BackupError::ImportStopped.into()
    }

    /// Settle the documents whose records ended before the import stopped, as
    /// they would have been had the file gone on: a file cut short keeps what
    /// its whole records held. A failure to settle them leaves them to the
    /// next run.
    async fn settle_pending(&mut self) {
        if self.header.is_some() && self.recorded.is_none() {
            let _ = self.merge_pending().await;
        }
    }

    /// `error`, which stops the import, once the documents whose records
    /// ended before it are settled, as they would have been had the file
    /// gone on: a file cut short keeps what its whole records held. A
    /// failure to settle them leaves them to the next run and does not hide
    /// `error`.
    pub(super) async fn stopped(&mut self, error: crate::Error) -> crate::Error {
        self.settle_pending().await;
        error
    }

    async fn drain(&mut self) -> crate::Result<()> {
        while let Some(event) = self.reader.next_event().map_err(BackupError::from)? {
            match event {
                Event::Header(header) => self.header(header).await?,
                Event::Trailer {
                    cid: trailer,
                    record,
                } => {
                    // The seal is checked as the trailer's digest is, before
                    // the import is recorded (`defra.backup.car.seal`).
                    crate::backup::seal::verify(&record)?;
                    self.trailer = Some(trailer);
                    match self.recorded {
                        Some(recorded) if recorded != trailer => {
                            return Err(BackupError::TrailerMismatch(Box::new((
                                recorded, trailer,
                            )))
                            .into());
                        }
                        Some(_) => {}
                        None => {
                            self.body().await?;
                            self.merge_pending_at_trailer().await?;
                            self.flush_relationships().await?;
                            self.revoked().await?;
                        }
                    }
                }
                _ if self.recorded.is_some() => {}
                Event::Block { cid, bytes } => self.block(cid, bytes).await?,
                Event::Record(record) => self.record(record).await?,
                Event::Unknown { .. } | Event::End => {}
            }
        }
        Ok(())
    }

    /// The header: a backup imported before is checked against its recorded
    /// trailer and applies nothing; an incremental one needs its parents
    /// imported (`defra.backup.car.incremental.parent`).
    async fn header(&mut self, header: Arc<HeaderRecord>) -> crate::Result<()> {
        let Some(root) = self.reader.root() else {
            return Err(BackupError::Archive(car::Error::NotABackup).into());
        };
        self.header = Some(root);
        self.merges.header(root).await;
        self.stage = Stage::Prelude;
        if let Some(recorded) = record::imported(&self.database, &root).await? {
            self.recorded = Some(recorded);
            return Ok(());
        }
        // A file is one end of a chain: an incremental names its parents, and a
        // full backup names none
        // (`defra.backup.car.verify.chain`, `proofs/tla/BackupChain.tla`
        // INV_AcceptedIsChain). A file that breaks it would restore as neither,
        // the parents it should have named being unknown.
        // An import reads one file into a store that may hold the parents it
        // names: a full backup naming parents is refused as a file whose own
        // header breaks the chain, the place it holds in it being this
        // store's, not a file's (`defra.backup.car.verify.chain`).
        match (header.kind, header.parents.is_empty()) {
            (BackupKind::Incremental, true) => {
                return Err(BackupError::Chain(ChainError::FirstIncremental).into());
            }
            (BackupKind::Full, false) => {
                return Err(BackupError::FullWithParents(header.parents.clone()).into());
            }
            _ => {}
        }
        if header.kind == BackupKind::Incremental {
            for parent in &header.parents {
                if !record::imported_trailer(&self.database, parent).await? {
                    return Err(BackupError::MissingParent(*parent).into());
                }
            }
            // The chain's relationships, held by its files before this one: an
            // incremental holds the complete set, and those it lacks are
            // revoked (`defra.backup.car.format.state`).
            for parent in &header.parents {
                let Some(recorded) = record::imported_header(&self.database, parent).await? else {
                    return Err(BackupError::MissingParent(*parent).into());
                };
                self.chain_relationships
                    .extend(record::relationships(&self.database, &recorded).await?);
                self.chain_headers.push(recorded);
            }
        }
        self.creator = header.node.clone();
        Ok(())
    }

    async fn record(&mut self, record: Record) -> crate::Result<()> {
        match record {
            Record::State(StateRecord::Version(version)) => {
                self.held_in_prelude("version", 0)?;
                self.versions.push(version);
            }
            Record::State(StateRecord::Policy(policy)) => {
                self.held_in_prelude("policy", policy.body.len())?;
                self.policies.push(policy);
            }
            Record::State(StateRecord::Lens(lens)) => {
                if self.stage == Stage::Body {
                    return Err(BackupError::OutOfOrder("lens").into());
                }
                self.prelude().await?;
                self.prelude_records += 1;
                if self.prelude_records > PRELUDE_RECORDS {
                    return Err(BackupError::PreludeTooLarge {
                        bytes: PRELUDE_BYTES,
                        records: PRELUDE_RECORDS,
                    }
                    .into());
                }
                self.lenses.push(lens);
            }
            Record::State(StateRecord::Relationship(relationship)) => {
                if !self.local_acp {
                    return Err(BackupError::RemoteAcp.into());
                }
                self.body().await?;
                self.relationships.push(relationship);
                if self.relationships.len() >= RELATIONSHIPS {
                    self.flush_relationships().await?;
                }
            }
            Record::Doc(doc) => {
                self.body().await?;
                // An entry naming no heads is a purge on the source node: the
                // chain held the document and that node no longer does. An
                // import is add-only: it adds what the backup holds and never
                // deletes, so a headless entry is skipped and the target keeps
                // the document, with any local update
                // (`defra.backup.car.incremental`).
                if doc.heads.is_empty() {
                    return Ok(());
                }
                for head in &doc.heads {
                    if self.awaited.contains_key(head)
                        || (self.pending_heads.contains(head) && !self.holds(head).await?)
                    {
                        return Err(BackupError::RepeatedHead(*head).into());
                    }
                }
                let created = self.created(&doc.genesis).await?;
                self.span = Some(Span {
                    collection_id: doc.collection_id.to_string(),
                    genesis: Some(doc.genesis),
                    heads: doc.heads,
                    created,
                    place: 0,
                });
            }
            Record::Coll(coll) => {
                self.body().await?;
                if !self.branchable.contains(&coll.collection_id) {
                    return Err(BackupError::ForeignCollectionRecord(coll.collection_id).into());
                }
                for head in &coll.heads {
                    if self.awaited.contains_key(head)
                        || (self.pending_heads.contains(head) && !self.holds(head).await?)
                    {
                        return Err(BackupError::RepeatedHead(*head).into());
                    }
                }
                self.span = Some(Span {
                    collection_id: coll.collection_id.to_string(),
                    genesis: None,
                    heads: coll.heads,
                    created: true,
                    place: 0,
                });
            }
            Record::Header(_) | Record::Trailer(_) => {}
        }
        Ok(())
    }

    /// Counts a prelude record of `bytes` bytes, refused out of order once
    /// the prelude ended or over the prelude's bounds.
    fn held_in_prelude(&mut self, kind: &'static str, bytes: usize) -> crate::Result<()> {
        if self.stage != Stage::Prelude {
            return Err(BackupError::OutOfOrder(kind).into());
        }
        self.prelude_records += 1;
        self.prelude_bytes += bytes;
        if self.prelude_records > PRELUDE_RECORDS || self.prelude_bytes > PRELUDE_BYTES {
            return Err(BackupError::PreludeTooLarge {
                bytes: PRELUDE_BYTES,
                records: PRELUDE_RECORDS,
            }
            .into());
        }
        Ok(())
    }

    /// Whether the document whose genesis is `genesis` is one this backup
    /// creates: the node does not hold it and no other caller holds its
    /// genesis mark, or an earlier run of this import created it for this
    /// caller. Its genesis is marked created in the next store write, before
    /// any of its blocks is stored, so a run cut short after storing them
    /// still knows the document as this backup's.
    ///
    /// The node holds a document whose genesis it merged and a document of
    /// the node still owns: one purged from a `@branchable` collection keeps
    /// its blocks merged in the collection's history with no owner, and a
    /// backup holding it creates it again, its owner and relationships with
    /// it (`defra.backup.car.import.populated`). The decision is the record's:
    /// a document held here is decided again in each transaction merging it
    /// (`held::ImportMerges::begin`), so a purge in between is not missed.
    async fn created(&mut self, genesis: &Cid) -> crate::Result<bool> {
        let held = record::owned(&self.database, genesis).await?;
        let header = self
            .header
            .ok_or(BackupError::Archive(car::Error::NotABackup))?;
        if !held {
            let mark = record::genesis_mark(&header, genesis);
            if record::held_by_other(&self.database, &mark, &self.caller).await? {
                return Ok(false);
            }
            self.marks.push(mark);
            return Ok(true);
        }
        if record::has_genesis_mark(&self.database, &header, genesis, &self.caller).await? {
            return Ok(true);
        }
        // A document the chain's earlier files created is still one this chain
        // creates: an incremental writes its entry and none of its blocks.
        for parent in &self.chain_headers {
            if record::has_genesis_mark(&self.database, parent, genesis, &self.caller).await? {
                self.marks.push(record::genesis_mark(&header, genesis));
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A block, checked against its signature and held for its stage.
    async fn block(&mut self, cid: Cid, bytes: Vec<u8>) -> crate::Result<()> {
        let encryption = self.check(cid, &bytes)?;
        match self.stage {
            Stage::Header | Stage::Prelude => {
                self.prelude_bytes += bytes.len();
                if self.prelude_bytes > PRELUDE_BYTES {
                    return Err(BackupError::PreludeTooLarge {
                        bytes: PRELUDE_BYTES,
                        records: PRELUDE_RECORDS,
                    }
                    .into());
                }
                self.definitions.push((cid, bytes));
                Ok(())
            }
            Stage::Lenses => {
                self.plain
                    .put(&cid, &bytes)
                    .await
                    .map_err(BackupError::from)?;
                Ok(())
            }
            Stage::Body if encryption => {
                self.put_bytes += bytes.len() + HELD_BLOCK;
                self.keys.push((cid, bytes));
                self.flush_when_full().await
            }
            Stage::Body => {
                if self.pending_heads.contains(&cid) && !self.holds(&cid).await? {
                    self.merge_pending().await?;
                }
                self.put_bytes += bytes.len() + HELD_BLOCK;
                let owner = self.awaited.remove(&cid);
                self.put_cids.insert(cid);
                self.puts.push((cid, bytes));
                match owner {
                    Some(owner) => self.merge_awaited(cid, owner).await,
                    None => self.flush_when_full().await,
                }
            }
        }
    }

    /// Whether the import holds `cid` already: stored, or in the store write
    /// it holds. Documents share a block whose bytes match, a field's value
    /// set alike, which the file holds once a span.
    async fn holds(&self, cid: &Cid) -> crate::Result<bool> {
        Ok(self.put_cids.contains(cid)
            || self.blockstore.has(cid).await.map_err(BackupError::from)?)
    }

    async fn flush_when_full(&mut self) -> crate::Result<()> {
        if self.put_bytes >= PUT_BYTES {
            self.flush().await?;
        }
        Ok(())
    }

    /// Checks a block's signature, held from the signature block before it
    /// (`defra.backup.car.import.integrity`), and whether the block is an
    /// encryption block.
    fn check(&mut self, cid: Cid, bytes: &[u8]) -> crate::Result<bool> {
        let Ok(block) = Block::from_dag_cbor(bytes) else {
            if let Ok(signature) = serde_ipld_dagcbor::from_slice::<Signature>(bytes) {
                if self.signatures.len() >= SIGNATURES {
                    return Err(BackupError::UnmatchedSignatures(SIGNATURES).into());
                }
                self.signatures.insert(cid, signature);
                return Ok(false);
            }
            return Ok(Encryption::from_dag_cbor(bytes).is_ok());
        };
        let Some(signature_cid) = block.signature else {
            return Ok(false);
        };
        let Some(signature) = self.signatures.remove(&signature_cid) else {
            return Err(BackupError::InvalidSignature(cid).into());
        };
        crate::block::verify::verified_signature_signer_did(&block, &signature)
            .map_err(|_| BackupError::InvalidSignature(cid))?;
        Ok(false)
    }

    /// Ends the prelude: stores policies (refusing a clash), merges
    /// definitions, names the versions' policies and activates versions with
    /// their indexes.
    async fn prelude(&mut self) -> crate::Result<()> {
        if self.stage != Stage::Prelude {
            return Ok(());
        }
        self.stage = Stage::Lenses;
        let definitions = std::mem::take(&mut self.definitions);
        let names: Vec<(String, Cid)> = self
            .versions
            .iter()
            .filter_map(|version| {
                let (_, bytes) = definitions
                    .iter()
                    .find(|(cid, _)| *cid == version.version_id)?;
                Some((state::definition_name(bytes)?, version.collection_id))
            })
            .collect();
        let policies = std::mem::take(&mut self.policies);
        if !policies.is_empty() && !self.local_acp {
            return Err(BackupError::RemoteAcp.into());
        }
        state::store_policies(&self.caller, &self.database, names, policies).await?;
        let blocks: Vec<(&Cid, &[u8])> = definitions
            .iter()
            .map(|(cid, bytes)| (cid, bytes.as_slice()))
            .collect();
        self.blockstore
            .put_many(&blocks)
            .await
            .map_err(BackupError::from)?;
        for (cid, bytes) in &definitions {
            if state::is_collection_definition(bytes) {
                merge(&self.handler, cid, bytes, BlockMetadata::schema_restore()).await?;
            }
        }
        let merged: Vec<Cid> = definitions.iter().map(|(cid, _)| *cid).collect();
        self.blockstore
            .mark_batch_as_merged(&merged)
            .await
            .map_err(BackupError::from)?;
        let versions = std::mem::take(&mut self.versions);
        self.branchable = versions
            .iter()
            .filter(|version| version.branchable)
            .map(|version| version.collection_id)
            .collect();
        state::name_policies(&self.caller, &self.database, &versions).await?;
        state::mark_branchable(&self.caller, &self.database, &versions).await?;
        let header = self
            .header
            .ok_or(BackupError::Archive(car::Error::NotABackup))?;
        state::relate(&self.caller, &self.database, &versions).await?;
        state::activate(
            &self.caller,
            &self.database,
            header,
            &self.context,
            &versions,
        )
        .await
    }

    /// Ends the prelude and the lenses, if they have not ended: the lens
    /// blocks are stored, so the migrations are set.
    async fn body(&mut self) -> crate::Result<()> {
        self.prelude().await?;
        if self.stage == Stage::Lenses {
            self.stage = Stage::Body;
            let lenses = std::mem::take(&mut self.lenses);
            state::set_lenses(
                &self.database,
                &self.plain,
                &self.caller,
                &self.context,
                lenses,
            )
            .await?;
        }
        self.end_span().await
    }

    /// Merges a head the file held after its record's span ended, as it
    /// arrives: the documents before it are merged first, as the head may
    /// depend on them (a chunk's delete on its parent's commit), and its
    /// history is stored, so it is merged alone.
    async fn merge_awaited(&mut self, cid: Cid, owner: Owner) -> crate::Result<()> {
        self.end_span().await?;
        self.merge_pending().await?;
        let bytes = self
            .blockstore
            .get(&cid)
            .await
            .map_err(BackupError::from)?
            .ok_or(BackupError::MissingHead(cid))?;
        let merged = self.merge_head(cid, &bytes, &owner).await;
        self.merges.arrived(&owner.doc_id).await;
        self.merges.settled().await;
        merged
    }

    /// Merges the head `head`, then marks merged what it applied. A field's
    /// head is applied by the composite that links it, so it is not merged
    /// here. A head the node applied already, in an earlier run or from a
    /// peer, is merged all the same: the merge handler's applied keys make
    /// that merge apply and check nothing, and the walk that marks what it
    /// applied stops at the merged head.
    async fn merge_head(&mut self, head: Cid, bytes: &[u8], owner: &Owner) -> crate::Result<()> {
        if field_head(bytes) {
            return Ok(());
        }
        let metadata = BlockMetadata::restore(&owner.doc_id, &owner.collection_id, &self.creator);
        merge(&self.handler, &head, bytes, metadata).await?;
        self.merges.merged(&owner.doc_id).await;
        self.settle(vec![head], !owner.doc_id.is_empty()).await?;
        if owner.created {
            self.publish_created(&owner.doc_id)?;
        }
        Ok(())
    }

    /// Marks merged the blocks the heads `heads` applied, now that their
    /// merges committed: each head, and each block it links that the node
    /// holds unmerged, a commit's signature included, with its pending mark
    /// cleared. A block already merged ends the walk there: what it links
    /// was merged with it. A `document` head applies its document's history;
    /// a collection's head applies the collection's own blocks and not the
    /// document commits they name, which their documents' heads apply. One
    /// no head of the backup applies, a purged document's, stays unmerged for
    /// a peer's history to apply.
    async fn settle(&self, heads: Vec<Cid>, document: bool) -> crate::Result<()> {
        let mut walk = heads;
        let mut batch = Vec::new();
        // The batch's blocks, merged once it is written.
        let mut batched = RapidHashSet::default();
        while let Some(cid) = walk.pop() {
            if batched.contains(&cid)
                || self
                    .blockstore
                    .is_merged(&cid)
                    .await
                    .map_err(BackupError::from)?
            {
                continue;
            }
            let Some(bytes) = self.blockstore.get(&cid).await.map_err(BackupError::from)? else {
                continue;
            };
            if let Ok(block) = Block::from_dag_cbor(&bytes) {
                if !document && matches!(block.delta, CrdtDelta::Composite(_)) {
                    continue;
                }
                walk.extend(block.all_links());
                walk.extend(block.signature);
            }
            batched.insert(cid);
            batch.push(cid);
            if batch.len() >= MARK_BLOCKS {
                self.mark_merged(std::mem::take(&mut batch)).await?;
                batched.clear();
            }
        }
        self.mark_merged(batch).await
    }

    /// Marks `cids` merged, in one transaction that checks the caller may
    /// still import.
    async fn mark_merged(&self, cids: Vec<Cid>) -> crate::Result<()> {
        if cids.is_empty() {
            return Ok(());
        }
        let cids = Arc::new(cids);
        let (caller, database) = (self.caller.clone(), Arc::clone(&self.database));
        self.database
            .transact_db(move |txn| {
                let cids = Arc::clone(&cids);
                let (caller, database) = (caller.clone(), Arc::clone(&database));
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &database, txn).await?;
                    let blockstore = txn.blockstore()?;
                    for cid in cids.iter() {
                        blockstore
                            .delete(&ToMergeIndexKey::new(*cid).bytes())
                            .await
                            .map_err(crate::Error::from)?;
                    }
                    Ok(())
                })
            })
            .await
    }

    /// Writes what is held, in one transaction that checks the caller may
    /// still import: the encryption blocks, the marks of what this backup
    /// created (leaving a mark another caller holds unchanged), and each
    /// block the node does not hold yet, pending
    /// (`defra.backup.car.import.local`). A block the node holds unmerged
    /// and untagged, a peer's fetch, is tagged pending, its age kept, since
    /// this import needs it; a merged one, or one already pending, is left
    /// as it is.
    ///
    /// One transaction, so a head is never stored without the key its merge
    /// needs, and no block of this import waits in the node's unmerged set
    /// without the import's mark: the governance sweep
    /// (`sweep_unmerged_governed`) re-drives that set's governed composites
    /// through a peer's merge and forwards what it merges, and passes over a
    /// pending block, which this import merges.
    async fn flush(&mut self) -> crate::Result<()> {
        if self.puts.is_empty() && self.keys.is_empty() && self.marks.is_empty() {
            return Ok(());
        }
        let puts = Arc::new(std::mem::take(&mut self.puts));
        self.put_cids.clear();
        let keys = Arc::new(std::mem::take(&mut self.keys));
        let marks = Arc::new(std::mem::take(&mut self.marks));
        let (caller, database) = (self.caller.clone(), Arc::clone(&self.database));
        self.database
            .transact_db(move |txn| {
                let (puts, keys, marks) =
                    (Arc::clone(&puts), Arc::clone(&keys), Arc::clone(&marks));
                let (caller, database) = (caller.clone(), Arc::clone(&database));
                Box::pin(async move {
                    crate::backup::allowed_in(&caller, &database, txn).await?;
                    let encstore = txn.encstore()?;
                    for (cid, bytes) in keys.iter() {
                        encstore.set(&cid.to_bytes(), bytes).await?;
                    }
                    let systemstore = txn.systemstore()?;
                    let mark_value = record::caller_value(&caller);
                    for mark in marks.iter() {
                        if let Some(held) = systemstore.get(mark).await? {
                            if held.as_ref() != mark_value.as_slice() {
                                continue;
                            }
                        }
                        systemstore.set(mark, &mark_value).await?;
                    }
                    let blockstore = txn.blockstore()?;
                    let now = now_unix();
                    for (cid, bytes) in puts.iter() {
                        let merge_key = ToMergeIndexKey::new(*cid).bytes();
                        match blockstore.get(&merge_key).await? {
                            // Held unmerged, a peer's fetch: this import's
                            // now, as old as it was.
                            Some(mark) if !marker_imported(&mark) => {
                                let fetched = marker_time(&mark).unwrap_or(now);
                                blockstore
                                    .set(&merge_key, &import_marker_value(fetched))
                                    .await?;
                            }
                            Some(_) => {}
                            None => {
                                let key = BlockstoreKey::new(*cid).bytes();
                                if !blockstore.has(&key).await? {
                                    blockstore.set(&key, bytes).await?;
                                    blockstore
                                        .set(&merge_key, &import_marker_value(now))
                                        .await?;
                                }
                            }
                        }
                    }
                    Ok(())
                })
            })
            .await?;
        self.put_bytes = 0;
        Ok(())
    }

    /// The relationships the chain held that this file lacks, once its own
    /// are stored: the file's set is the complete one
    /// (`defra.backup.car.format.state`). Nothing for a full backup, which
    /// holds every relationship the node's files before it could. Held for
    /// the completion's transaction, which removes them as it records the
    /// file.
    async fn revoked(&mut self) -> crate::Result<()> {
        if self.chain_relationships.is_empty() {
            return Ok(());
        }
        // A relationship is its five fields: one carried is the chain's, so a
        // file writing the complete set again revokes nothing, and an indexed
        // key, not a scan of the held set, finds it
        // (`defra.backup.car.format.state`). The file's set is every
        // relationship it holds, stored, accepted or skipped: one it holds
        // is never revoked by it, whatever its object reads at the
        // completion. One on what no import of this caller's still marks
        // created, a document purged and added again among them, is the
        // node's own: the completion leaves it (`record::record`).
        let held: RapidHashSet<RelationshipKey<'_>> = self
            .held_relationships
            .iter()
            .chain(&self.unrecorded_relationships)
            .map(RelationshipKey::of)
            .collect();
        let revoked: Vec<_> = std::mem::take(&mut self.chain_relationships)
            .into_iter()
            .filter(|relationship| !held.contains(&RelationshipKey::of(relationship)))
            .collect();
        if revoked.is_empty() {
            return Ok(());
        }
        self.revocations = state::revocations(revoked)?;
        Ok(())
    }

    async fn flush_relationships(&mut self) -> crate::Result<()> {
        if self.relationships.is_empty() {
            return Ok(());
        }
        self.merge_pending().await?;
        let header = self
            .header
            .ok_or(BackupError::Archive(car::Error::NotABackup))?;
        let relationships = std::mem::take(&mut self.relationships);
        // A relationship's document is one this file created or a file of the
        // chain before it: an incremental writes the complete relationship set
        // again and no entry for an unchanged document, so the chain's earlier
        // files are what mark those documents created
        // (`defra.backup.car.import.access_control`).
        let restored = state::store_relationships(
            &self.caller,
            &self.database,
            header,
            &self.chain_headers,
            &self.branchable,
            &self.foreign,
            &relationships,
        )
        .await?;
        for (relationship, restored) in relationships.into_iter().zip(restored) {
            match restored {
                Restored::Stored => self.held_relationships.push(relationship),
                // Neither is recorded as one the import added: the node's own.
                Restored::Accepted => self.unrecorded_relationships.push(relationship),
                Restored::Skipped => {
                    self.report.skip(&relationship);
                    self.unrecorded_relationships.push(relationship);
                }
            }
        }
        Ok(())
    }
}

/// Whether the head `bytes` is a field's: a document's head set names its
/// fields' heads beside its composites', and a field block is applied by
/// the composite that links it, whose history the import merges, never on
/// its own.
fn field_head(bytes: &[u8]) -> bool {
    Block::from_dag_cbor(bytes).is_ok_and(|block| block.delta.field().is_some())
}

/// Merges one block the import stored through `handler`.
async fn merge(
    handler: &DbMergeHandler,
    cid: &Cid,
    bytes: &[u8],
    metadata: BlockMetadata<'_>,
) -> crate::Result<()> {
    let collection = metadata.collection_id.unwrap_or_default();
    applied(
        cid,
        collection,
        handler.handle_block(cid, bytes, metadata).await,
    )
}

/// Whether a merge applied the block: merged, or skipped because the node
/// holds it already. Anything else stops the import with its reason, a
/// skip for good too: the backup is then not restored whole, and recording
/// it would leave the rest out of every later run.
fn applied(
    cid: &Cid,
    collection: &str,
    merged: Result<MergeOutcome, MergeError>,
) -> crate::Result<()> {
    let reason = match merged {
        Ok(MergeOutcome::Merged) => return Ok(()),
        Ok(MergeOutcome::Skipped {
            reason,
            terminal: true,
        }) if MergeOutcome::skip_reason_is_applied(&reason)
            || reason == crate::merge::merge_handler::FIELD_BLOCK_MERGED_VIA_COMPOSITE =>
        {
            return Ok(())
        }
        Ok(MergeOutcome::Skipped { reason, .. } | MergeOutcome::Rejected { reason }) => reason,
        Ok(MergeOutcome::Yielded) => "the merge stopped before it finished".to_owned(),
        Ok(_) => "the merge ended in a way this import does not know".to_owned(),
        Err(MergeError::RestoreKeyMissing { doc_id }) => {
            return Err(BackupError::MissingKey(doc_id).into())
        }
        Err(MergeError::RestoreMissingParent(link)) => {
            return Err(BackupError::UnknownLink(link).into())
        }
        Err(MergeError::RestoreForeignHead { claimed, resolved }) if claimed.is_empty() => {
            return Err(BackupError::DocumentHeadInCollection(Box::new((
                collection.to_owned(),
                *cid,
                resolved,
            )))
            .into())
        }
        Err(MergeError::RestoreForeignHead { claimed, resolved }) => {
            return Err(BackupError::ForeignHead(Box::new((*cid, claimed, resolved))).into())
        }
        // A merge refused because the caller may no longer import stops the
        // import with the refusal a refused import gives, not with a merge's
        // rendering of it: `reqs/defra/backup.md` names that error
        // (`defra.backup.car.import`).
        Err(MergeError::ImportPurged(doc_id)) => {
            return Err(BackupError::PurgedWhileImported(doc_id).into())
        }
        Err(MergeError::ImportRefused(permission)) => {
            return Err(crate::Error::NotAuthorized { permission })
        }
        // The same check failing for another reason keeps its own error: it
        // is not a refusal the caller got.
        Err(MergeError::ImportCheckFailed(error)) => return Err(error),
        Err(error) => error.to_string(),
    };
    Err(BackupError::NotMerged(Box::new((*cid, reason))).into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cid() -> Cid {
        defra_core::block::generate_cid_from_bytes(b"a block").unwrap()
    }

    fn refusal(merged: Result<MergeOutcome, MergeError>) -> String {
        applied(&cid(), "", merged).unwrap_err().to_string()
    }

    /// A batch whose held heads reach its byte bound inside one document's
    /// record merges them there, in file order, rather than holding the
    /// record whole: the bound is reached and drained, and every head still
    /// merges. Deleting the drain in `heads` leaves the record held past the
    /// bound, and `peak_held` proves it.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.batched")]
    fn a_record_that_fills_a_batch_is_drained_inside_its_span() {
        use defra_core::RequestContext;
        use document::{Document, NormalValue};
        use query::mutator::DocMutator as _;

        workers::block_on(async {
            let source_store = Arc::new(storage::RegolithStore::in_memory().unwrap());
            let source = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::clone(&source_store),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            source
                .add_collection(
                    &RequestContext::ambient(),
                    "type User { name: String, pad: String }",
                )
                .await
                .unwrap();
            let version = source.get_collection("User").unwrap().unwrap().schema_arc();
            let mutator = crate::write::autocommit::AutoCommitMutator::new(Arc::clone(&source));
            let mut doc = Document::new(Arc::clone(&version));
            doc.set("name", NormalValue::String("only".into())).unwrap();
            doc.set("pad", NormalValue::String("x".repeat(256 << 10)))
                .unwrap();
            mutator.create("User", doc).await.unwrap();
            let mut stream =
                crate::backup::export_backup(&source, crate::backup::ExportOptions::default())
                    .await
                    .unwrap();
            let mut file = Vec::new();
            while let Some(chunk) = stream.next().await.unwrap() {
                file.extend_from_slice(&chunk);
            }

            let target = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            target
                .add_collection(
                    &RequestContext::ambient(),
                    "type User { name: String, pad: String }",
                )
                .await
                .unwrap();
            let mut restore = Restore::new(&RequestContext::ambient(), &target).unwrap();
            // One head fills the batch: the drain runs inside the span
            // rather than at its end, which is what the peaks record.
            restore.batch_bytes = 1;
            restore.feed(&file).await.unwrap();
            // The peaks are the import's own, read before `end` takes it: a
            // record that filled a batch was drained while it was parsed.
            let (peak_held, peak_merges) = (restore.peak_held, restore.peak_merges);
            restore.end().await.unwrap();
            assert!(
                peak_merges > 0,
                "no batch was drained inside its span: held {peak_held} bytes at most"
            );
        })
        .unwrap();
    }

    /// Two records that are each under the head bound never share a batch
    /// over it: the second record's span starts a batch of its own
    /// (`defra.backup.car.import`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.batched")]
    fn a_batch_never_holds_more_heads_than_the_bound() {
        use defra_core::RequestContext;
        workers::block_on(async {
            let target = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            let mut restore = Restore::new(&RequestContext::ambient(), &target).unwrap();
            for round in 0..2u32 {
                let heads: Vec<Cid> = (0..40_001u32)
                    .map(|i| {
                        defra_core::block::generate_cid_from_bytes(
                            format!("{round}-{i}").as_bytes(),
                        )
                        .unwrap()
                    })
                    .collect();
                restore.span = Some(Span {
                    collection_id: "bae-collection".to_owned(),
                    genesis: None,
                    heads,
                    created: true,
                    place: 0,
                });
                restore.end_span().await.unwrap();
            }
            assert!(
                restore.pending_head_count <= batch::BATCH_HEADS,
                "a batch holds {} heads, over its bound of {}",
                restore.pending_head_count,
                batch::BATCH_HEADS
            );
        })
        .unwrap();
    }

    /// The head count never splits one record: a span over the bound on its
    /// own is kept pending as one span, and the next record's span starts a
    /// batch of its own (`defra.backup.car.import`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.batched")]
    fn a_batch_holds_one_records_heads_together_over_the_bound() {
        use defra_core::RequestContext;
        workers::block_on(async {
            let target = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            let mut restore = Restore::new(&RequestContext::ambient(), &target).unwrap();
            let heads = |round: &str, count: u32| -> Vec<Cid> {
                (0..count)
                    .map(|i| {
                        defra_core::block::generate_cid_from_bytes(
                            format!("{round}-{i}").as_bytes(),
                        )
                        .unwrap()
                    })
                    .collect()
            };
            restore.span = Some(Span {
                collection_id: "bae-collection".to_owned(),
                genesis: None,
                heads: heads("over", 70_000),
                created: true,
                place: 0,
            });
            restore.end_span().await.unwrap();
            // Over the bound alone, the span is kept pending whole.
            assert!(
                restore.pending_head_count > batch::BATCH_HEADS,
                "the head count split the record's span"
            );
            restore.span = Some(Span {
                collection_id: "bae-collection".to_owned(),
                genesis: None,
                heads: heads("next", 3),
                created: true,
                place: 0,
            });
            restore.end_span().await.unwrap();
            // The next record's span did not join it: the over-bound batch
            // was drained before this one was pushed.
            assert_eq!(
                restore.pending_head_count, 3,
                "the next record's span joined the batch over the bound"
            );
        })
        .unwrap();
    }

    /// A batch's byte bound is met before a head joins it: with a bound
    /// between one head and two, two documents' heads merge in batches of
    /// one, not one batch of two that is over the bound when it merges.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.batched")]
    fn a_batch_is_bounded_before_a_head_joins_it() {
        use defra_core::RequestContext;
        use document::{Document, NormalValue};
        use query::mutator::DocMutator as _;

        workers::block_on(async {
            let source = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            source
                .add_collection(
                    &RequestContext::ambient(),
                    "type User { name: String, pad: String }",
                )
                .await
                .unwrap();
            let version = source.get_collection("User").unwrap().unwrap().schema_arc();
            let mutator = crate::write::autocommit::AutoCommitMutator::new(Arc::clone(&source));
            for name in ["first", "second"] {
                let mut doc = Document::new(Arc::clone(&version));
                doc.set("name", NormalValue::String(name.into())).unwrap();
                doc.set("pad", NormalValue::String("x".repeat(64))).unwrap();
                mutator.create("User", doc).await.unwrap();
            }
            let mut stream =
                crate::backup::export_backup(&source, crate::backup::ExportOptions::default())
                    .await
                    .unwrap();
            let mut file = Vec::new();
            while let Some(chunk) = stream.next().await.unwrap() {
                file.extend_from_slice(&chunk);
            }

            let target = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            target
                .add_collection(
                    &RequestContext::ambient(),
                    "type User { name: String, pad: String }",
                )
                .await
                .unwrap();
            let mut restore = Restore::new(&RequestContext::ambient(), &target).unwrap();
            // More than one head, less than two: a batch holding one head is
            // under the bound, a batch holding two is over it.
            restore.batch_bytes = 500;
            restore.feed(&file).await.unwrap();
            let (peak_held, peak_merges) = (restore.peak_held, restore.peak_merges);
            restore.end().await.unwrap();
            assert_eq!(
                peak_merges, 1,
                "a batch of {peak_merges} heads merged, holding {peak_held} bytes: the second \
                 head joined a batch that was then over its bound"
            );
        })
        .unwrap();
    }

    /// A document record with no heads queues no head to merge or await, so
    /// it leaves no entry in the restore-wide created set: a batch drain
    /// must not keep an entry no merge can publish (`defra.backup.car.import`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.batched")]
    fn a_record_with_no_heads_leaves_no_creating_entry() {
        use defra_core::RequestContext;
        use document::{Document, NormalValue};
        use query::mutator::DocMutator as _;

        workers::block_on(async {
            let source = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            source
                .add_collection(&RequestContext::ambient(), "type User { name: String }")
                .await
                .unwrap();
            let version = source.get_collection("User").unwrap().unwrap().schema_arc();
            let mutator = crate::write::autocommit::AutoCommitMutator::new(Arc::clone(&source));
            for name in ["first", "second"] {
                let mut doc = Document::new(Arc::clone(&version));
                doc.set("name", NormalValue::String(name.into())).unwrap();
                mutator.create("User", doc).await.unwrap();
            }
            let mut stream =
                crate::backup::export_backup(&source, crate::backup::ExportOptions::default())
                    .await
                    .unwrap();
            let mut exported = Vec::new();
            while let Some(chunk) = stream.next().await.unwrap() {
                exported.extend_from_slice(&chunk);
            }

            let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
            let mut events = Vec::new();
            let mut rest = exported.as_slice();
            while !rest.is_empty() {
                let (now, later) = rest.split_at(reader.input_room().clamp(1, rest.len()));
                reader.feed(now).unwrap();
                while let Some(event) = reader.next_event().unwrap() {
                    events.push(event);
                }
                rest = later;
            }
            events.extend(reader.finish().unwrap());
            let mut writer = car::ArchiveWriter::new(car::WriterOptions::default()).unwrap();
            let mut file = Vec::new();
            let mut documents = 0;
            for event in events {
                let chunks = match event {
                    Event::Header(header) => writer.header(&header).unwrap(),
                    Event::Block { cid, bytes } => writer.block(&cid, &bytes).unwrap(),
                    Event::Record(mut record) => {
                        if let Record::Doc(doc) = &mut record {
                            documents += 1;
                            if documents == 1 {
                                doc.heads.clear();
                            }
                        }
                        writer.record(&record).unwrap()
                    }
                    Event::Trailer { .. } => writer.finish().unwrap().chunks,
                    Event::Unknown { .. } | Event::End => continue,
                };
                file.extend(chunks.concat());
            }

            let target = Arc::new(
                DB::open_from_arc_with_options(
                    Arc::new(storage::RegolithStore::in_memory().unwrap()),
                    crate::DbOptions::new().with_development(true),
                )
                .await
                .unwrap(),
            );
            target
                .add_collection(&RequestContext::ambient(), "type User { name: String }")
                .await
                .unwrap();
            let mut restore = Restore::new(&RequestContext::ambient(), &target).unwrap();
            restore.feed(&file).await.unwrap();
            restore.merge_pending().await.unwrap();
            assert!(
                restore.creating.is_empty(),
                "a record with no heads staged {} created entries",
                restore.creating.len()
            );
            restore.end().await.unwrap();
        })
        .unwrap();
    }

    #[test]
    fn a_block_the_node_holds_already_is_applied() {
        applied(&cid(), "", Ok(MergeOutcome::Merged)).unwrap();
        applied(
            &cid(),
            "",
            Ok(MergeOutcome::terminal_skip(MergeOutcome::ALREADY_MERGED)),
        )
        .unwrap();
        // A field block its composite applies, the composite coming after it.
        applied(
            &cid(),
            "",
            Ok(MergeOutcome::terminal_skip(
                crate::merge::merge_handler::FIELD_BLOCK_MERGED_VIA_COMPOSITE,
            )),
        )
        .unwrap();
    }

    #[test]
    fn a_skip_for_good_that_applied_nothing_stops_the_import() {
        assert_eq!(
            refusal(Ok(MergeOutcome::terminal_skip(
                "the chunk is not stored here"
            ))),
            format!(
                "backup block {} was not merged: the chunk is not stored here",
                cid()
            )
        );
    }

    #[test]
    fn a_missing_key_stops_the_import_with_the_backups_own_error() {
        assert_eq!(
            refusal(Err(MergeError::RestoreKeyMissing {
                doc_id: "bae-1".into()
            })),
            "backup is missing the encryption key for document bae-1"
        );
    }

    #[test]
    fn an_unfinished_merge_names_no_rust_value() {
        assert_eq!(
            refusal(Ok(MergeOutcome::Yielded)),
            format!(
                "backup block {} was not merged: the merge stopped before it finished",
                cid()
            )
        );
    }

    const DAC_POLICY: &str = "name: Sensitive Rows\nresources:\n  - name: users\n    relations:\n      - name: reader\n    permissions:\n      - name: read\n        expr: reader\n      - name: update\n      - name: delete\n";
    const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const STRANGER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

    /// A node with local document access control, its ACP store, and a
    /// caller acting as `OWNER`.
    fn dac_node() -> (Arc<DB>, Arc<acp::PersistentZanzibarStore>, RequestContext) {
        let store = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let db = Arc::new(
            DB::from_arc_with_options(
                Arc::clone(&store),
                crate::DbOptions::new().with_development(true),
            )
            .unwrap(),
        );
        let acp_store = Arc::new(acp::PersistentZanzibarStore::from_store(store));
        db.set_dac_policies(Arc::new(crate::DacPolicies::local(acp_store.clone())));
        db.set_document_acp(Arc::new(acp::ZanzibarDocumentACP::new(acp_store.clone())));
        let caller = RequestContext::default()
            .with_identity(Some(OWNER.to_owned()))
            .with_creator(Some(OWNER.to_owned()));
        (db, acp_store, caller)
    }

    /// A relationship of the file is the file's whatever the import made of
    /// it: one the chain recorded and the file holds is never revoked by
    /// the file's import, though it was accepted as the node's own and its
    /// object reads this caller's created mark by the time the import is
    /// recorded (`defra.backup.car.import.access_control`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.access_control")]
    fn a_relationship_the_file_holds_is_never_revoked() {
        use acp::ZanzibarStore as _;

        workers::block_on(async {
            let (db, acp_store, caller) = dac_node();
            let policy_id = db.add_dac_policy_as(&caller, DAC_POLICY).await.unwrap();
            let subject = zanzibar::types::Subject::Entity(zanzibar::Did::new(OWNER).unwrap());
            let tuple = zanzibar::types::Relationship {
                resource: "users".into(),
                object_id: "bae-doc".into(),
                relation: "owner".into(),
                subject: subject.clone(),
            };
            acp_store
                .store_relationship(&policy_id, &tuple)
                .await
                .unwrap();
            let relationship = RelationshipState::new(
                policy_id.clone(),
                "users".into(),
                "bae-doc".into(),
                "owner".into(),
                OWNER.into(),
            );
            let header = cid();
            let trailer = defra_core::block::generate_cid_from_bytes(b"trailer").unwrap();
            let mut restore = Restore::new(&caller, &db).unwrap();
            restore.header = Some(header);
            restore.trailer = Some(trailer);
            restore.chain_relationships = vec![relationship.clone()];
            restore.relationships = vec![relationship];
            restore.flush_relationships().await.unwrap();
            restore.revoked().await.unwrap();
            // The object reads this caller's created mark once the import
            // records the file.
            let txn = db.new_txn(false).await.unwrap();
            txn.systemstore()
                .unwrap()
                .set(
                    &record::doc_mark(&header, "bae-doc"),
                    &record::caller_value(&caller),
                )
                .await
                .unwrap();
            txn.commit().await.unwrap();
            record::record(
                &caller,
                &db,
                header,
                trailer,
                &[],
                &restore.held_relationships,
                &restore.revocations,
            )
            .await
            .unwrap();
            assert!(
                acp_store
                    .has_relationship(&policy_id, "users", "bae-doc", "owner", &subject)
                    .await
                    .unwrap(),
                "the import revoked a relationship its file holds: {} revocation(s)",
                restore.revocations.len()
            );
        })
        .unwrap();
    }

    /// A document the node held when its record arrived and purged before
    /// the import merged it is one the import creates: whether the node
    /// holds it is decided in the merge's own transaction, so the import
    /// restores its owner rather than recreating it with none
    /// (`defra.backup.car.import.populated`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.populated")]
    fn a_document_purged_before_its_merge_comes_back_with_its_owner() {
        restores_the_owner_of_a_document_purged_before_its_merge(false);
    }

    /// The same for a head the file holds only after its document's batch
    /// merged: the import forgets the batch's documents once it merged, so
    /// that head's merge has to decide for itself.
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.populated")]
    fn a_document_purged_before_its_late_heads_merge_comes_back_with_its_owner() {
        restores_the_owner_of_a_document_purged_before_its_merge(true);
    }

    /// Imports a document purged once its record arrived, its head merged
    /// with its batch or, with `late`, alone as one the file held later.
    fn restores_the_owner_of_a_document_purged_before_its_merge(late: bool) {
        use car::{ArchiveWriter, WriterOptions};
        use document::{Document, NormalValue};
        use query::mutator::DocMutator as _;

        workers::block_on(async {
            let (db, _, caller) = dac_node();
            let policy_id = db.add_dac_policy_as(&caller, DAC_POLICY).await.unwrap();
            db.add_collection(
                &caller,
                &format!(
                    r#"type Users @branchable @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
                ),
            )
            .await
            .unwrap();
            let version = db.get_collection("Users").unwrap().unwrap().schema_arc();
            let mut doc = Document::new(version);
            doc.set("name", NormalValue::String("Ada".into())).unwrap();
            let doc_id = crate::write::autocommit::AutoCommitMutator::new(Arc::clone(&db))
                .create_as(&caller, "Users", doc)
                .await
                .unwrap()
                .doc_id;
            let acp = db.document_acp().unwrap().clone();

            let mut stream =
                crate::backup::export_backup(&db, crate::backup::ExportOptions::default())
                    .await
                    .unwrap();
            let mut exported = Vec::new();
            while let Some(chunk) = stream.next().await.unwrap() {
                exported.extend_from_slice(&chunk);
            }
            let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
            let mut events = Vec::new();
            let mut rest = exported.as_slice();
            while !rest.is_empty() {
                let (now, later) = rest.split_at(reader.input_room().clamp(1, rest.len()));
                reader.feed(now).unwrap();
                while let Some(event) = reader.next_event().unwrap() {
                    events.push(event);
                }
                rest = later;
            }
            events.extend(reader.finish().unwrap());
            // One frame a section, so the import can stop right after the
            // document's record.
            let mut writer = ArchiveWriter::new(WriterOptions {
                frame_target: 1,
                ..WriterOptions::default()
            })
            .unwrap();
            let mut chunks: Vec<Vec<u8>> = Vec::new();
            let mut genesis = None;
            for event in events {
                let produced = match event {
                    Event::Header(header) => writer.header(&header).unwrap(),
                    Event::Block { cid, bytes } => writer.block(&cid, &bytes).unwrap(),
                    Event::Record(record) => {
                        if let Record::Doc(doc) = &record {
                            genesis = Some(doc.genesis);
                        }
                        writer.record(&record).unwrap()
                    }
                    Event::Trailer { .. } => writer.finish().unwrap().chunks,
                    Event::Unknown { .. } | Event::End => continue,
                };
                chunks.extend(produced.into_iter().filter(|chunk| !chunk.is_empty()));
            }
            let genesis = genesis.unwrap();

            // The record arrives while the node holds the document.
            let mut restore = Restore::new(&caller, &db).unwrap();
            let mut next = 0;
            while restore.span.as_ref().and_then(|span| span.genesis) != Some(genesis) {
                restore.feed(&chunks[next]).await.unwrap();
                next += 1;
            }
            // The node purges it before the import merges it.
            assert_eq!(
                db.purge_by_doc_ids("Users", std::slice::from_ref(&doc_id), None)
                    .await
                    .unwrap(),
                1
            );
            let merges = Arc::clone(&restore.merges);
            if late {
                let span = restore.span.take().unwrap();
                let owner = Owner {
                    doc_id: doc_id.to_string(),
                    collection_id: span.collection_id,
                    created: span.created,
                    place: 0,
                };
                merges.held(owner.doc_id.clone(), genesis, false).await;
                merges.late(&owner.doc_id).await;
                restore.merge_awaited(genesis, owner).await.unwrap();
                assert_eq!(merges.count().await, 0);
            }
            for chunk in &chunks[next..] {
                restore.feed(chunk).await.unwrap();
            }
            let report = restore.end().await.unwrap();
            assert_eq!(report.skipped, 0, "the owner was skipped: {report:?}");
            assert_eq!(
                merges.count().await,
                0,
                "the import still holds documents whose batch merged"
            );
            assert!(
                acp.is_doc_registered(&policy_id, "users", &doc_id.to_string())
                    .await
                    .unwrap(),
                "the document came back with no owner"
            );
        })
        .unwrap();
    }

    /// `node`'s `Users`, a `@branchable` collection under [`DAC_POLICY`],
    /// both added by `caller`, and the policy's ID.
    async fn users_on(db: &Arc<DB>, caller: &RequestContext) -> String {
        let policy_id = db.add_dac_policy_as(caller, DAC_POLICY).await.unwrap();
        db.add_collection(
            caller,
            &format!(
                r#"type Users @branchable @policy(id: "{policy_id}", resource: "users") {{ name: String }}"#
            ),
        )
        .await
        .unwrap();
        policy_id
    }

    /// Adds the document `name` to `db`'s `Users` as `caller`.
    async fn add_user(db: &Arc<DB>, caller: &RequestContext, name: &str) -> document::Document {
        use query::mutator::DocMutator as _;

        let version = db.get_collection("Users").unwrap().unwrap().schema_arc();
        let mut doc = document::Document::new(version);
        doc.set("name", document::NormalValue::String(name.into()))
            .unwrap();
        crate::write::autocommit::AutoCommitMutator::new(Arc::clone(db))
            .create_as(caller, "Users", doc)
            .await
            .unwrap()
            .document
    }

    /// The events of a full backup of `db`.
    async fn exported(db: &Arc<DB>) -> Vec<Event> {
        let mut stream = crate::backup::export_backup(db, crate::backup::ExportOptions::default())
            .await
            .unwrap();
        let mut reader = ArchiveReader::new(ReaderOptions::default()).unwrap();
        let mut events = Vec::new();
        while let Some(chunk) = stream.next().await.unwrap() {
            let mut rest = &chunk[..];
            while !rest.is_empty() {
                let (now, later) = rest.split_at(reader.input_room().clamp(1, rest.len()));
                reader.feed(now).unwrap();
                while let Some(event) = reader.next_event().unwrap() {
                    events.push(event);
                }
                rest = later;
            }
        }
        events.extend(reader.finish().unwrap());
        events
    }

    /// `events` as a file, one chunk for each event that writes something.
    fn file_of(events: Vec<Event>) -> Vec<Vec<u8>> {
        let mut writer = car::ArchiveWriter::new(car::WriterOptions {
            frame_target: 1,
            ..car::WriterOptions::default()
        })
        .unwrap();
        let mut chunks: Vec<Vec<u8>> = Vec::new();
        for event in events {
            let produced = match event {
                Event::Header(header) => writer.header(&header).unwrap(),
                Event::Block { cid, bytes } => writer.block(&cid, &bytes).unwrap(),
                Event::Record(record) => writer.record(&record).unwrap(),
                Event::Trailer { .. } => writer.finish().unwrap().chunks,
                Event::Unknown { .. } | Event::End => continue,
            };
            chunks.extend(produced.into_iter().filter(|chunk| !chunk.is_empty()));
        }
        chunks
    }

    /// A document with two heads that the import creates, purged once the
    /// first merged and before the second does: the second alone would bring
    /// back a document without its first commit or its owner, so the import
    /// stops, and the backup imported again restores all of it
    /// (`defra.backup.car.import.populated`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.populated")]
    fn a_document_purged_between_its_heads_merges_stops_the_import() {
        use query::mutator::DocMutator as _;

        workers::block_on(async {
            let (source, _, caller) = dac_node();
            let policy_id = users_on(&source, &caller).await;
            let mut doc = add_user(&source, &caller, "Ada").await;
            let doc_id = doc.id().unwrap().clone();
            let first = file_of(exported(&source).await);
            doc.set("name", document::NormalValue::String("Grace".into()))
                .unwrap();
            crate::write::autocommit::AutoCommitMutator::new(Arc::clone(&source))
                .update_as(
                    &caller,
                    "Users",
                    doc,
                    ["name".to_owned()].into_iter().collect(),
                )
                .await
                .unwrap();
            // The record names both commits as heads, the second one's block
            // after the document's others.
            let mut events = exported(&source).await;
            let at = events
                .iter()
                .position(|event| matches!(event, Event::Record(Record::Doc(_))))
                .unwrap();
            let Event::Record(Record::Doc(record)) = &mut events[at] else {
                unreachable!()
            };
            let (genesis, update) = (record.genesis, record.heads[0]);
            assert_ne!(genesis, update);
            record.heads = vec![genesis, update];
            let block = events
                .iter()
                .position(|event| matches!(event, Event::Block { cid, .. } if *cid == update))
                .unwrap();
            let late = events.remove(block);
            let end = at
                + 1
                + events[at + 1..]
                    .iter()
                    .position(|event| !matches!(event, Event::Block { .. }))
                    .unwrap();
            let mut before = 0;
            events.insert(end, late);
            let second = file_of(events);
            let mut probe = ArchiveReader::new(ReaderOptions::default()).unwrap();
            let mut seen = 0;
            while seen < end {
                probe.feed(&second[before]).unwrap();
                while probe.next_event().unwrap().is_some() {
                    seen += 1;
                }
                before += 1;
            }
            assert_eq!(seen, end, "the late head shares a chunk");

            // The node held the document and purged it: the collection's
            // history keeps its first commit.
            let (db, _, _) = dac_node();
            let mut restore = Restore::new(&caller, &db).unwrap();
            for chunk in &first {
                restore.feed(chunk).await.unwrap();
            }
            restore.end().await.unwrap();
            let purge = || async {
                db.purge_by_doc_ids("Users", std::slice::from_ref(&doc_id), None)
                    .await
                    .unwrap()
            };
            assert_eq!(purge().await, 1);

            let mut restore = Restore::new(&caller, &db).unwrap();
            for chunk in &second[..before] {
                restore.feed(chunk).await.unwrap();
            }
            restore.end_span().await.unwrap();
            restore.merge_pending().await.unwrap();
            assert!(
                restore.awaited.contains_key(&update),
                "the head is not late"
            );
            assert_eq!(purge().await, 1, "the first head did not merge");
            let mut stopped = None;
            for chunk in &second[before..] {
                if let Err(error) = restore.feed(chunk).await {
                    stopped = Some(error.to_string());
                    break;
                }
            }
            assert_eq!(
                stopped,
                Some(format!(
                    "document {doc_id} was purged while the import was merging it: import the backup again to restore it"
                ))
            );
            drop(restore);
            assert!(
                !record::owned(&db, &update).await.unwrap(),
                "the second head brought back a part of the document"
            );

            let mut restore = Restore::new(&caller, &db).unwrap();
            for chunk in &second {
                restore.feed(chunk).await.unwrap();
            }
            let report = restore.end().await.unwrap();
            assert_eq!(report.skipped, 0, "the owner was skipped: {report:?}");
            for commit in [genesis, update] {
                assert!(record::owned(&db, &commit).await.unwrap(), "{commit} is missing");
            }
            assert!(db
                .document_acp()
                .unwrap()
                .is_doc_registered(&policy_id, "users", &doc_id.to_string())
                .await
                .unwrap());
        })
        .unwrap();
    }

    /// A document whose merge committed and whose blocks are not marked
    /// merged yet, as an import stopped between the two leaves it, is one
    /// the node holds: a backup naming another owner for it grants that
    /// owner nothing (`defra.backup.car.import.access_control`).
    #[test]
    #[mantra_macros::req_test("defra.backup.car.import.access_control")]
    fn a_document_merged_but_not_marked_so_takes_no_other_backups_owner() {
        workers::block_on(async {
            let (db, _, caller) = dac_node();
            let policy_id = users_on(&db, &caller).await;
            let doc_id = add_user(&db, &caller, "Ada").await.id().unwrap().clone();
            let (other_db, _, _) = dac_node();
            let other = RequestContext::default()
                .with_identity(Some(STRANGER.to_owned()))
                .with_creator(Some(STRANGER.to_owned()));
            assert_eq!(users_on(&other_db, &other).await, policy_id);
            assert_eq!(
                *add_user(&other_db, &other, "Ada").await.id().unwrap(),
                doc_id
            );
            let events = exported(&other_db).await;
            let genesis = events
                .iter()
                .find_map(|event| match event {
                    Event::Record(Record::Doc(doc)) => Some(doc.genesis),
                    _ => None,
                })
                .unwrap();
            assert!(record::owned(&db, &genesis).await.unwrap());
            db.transact_db(move |txn| {
                Box::pin(async move {
                    txn.blockstore()?
                        .set(
                            &ToMergeIndexKey::new(genesis).bytes(),
                            &import_marker_value(now_unix()),
                        )
                        .await?;
                    Ok(())
                })
            })
            .await
            .unwrap();

            let mut restore = Restore::new(&caller, &db).unwrap();
            for chunk in &file_of(events) {
                restore.feed(chunk).await.unwrap();
            }
            let report = restore.end().await.unwrap();
            let acp = db.document_acp().unwrap().clone();
            assert!(
                !acp.check_doc_access(
                    &acp::Identity::from(STRANGER.parse::<identity::Did>().unwrap()),
                    acp::DocumentPermission::Read,
                    &policy_id,
                    "users",
                    &doc_id.to_string(),
                )
                .await
                .unwrap(),
                "the other backup's owner reads the document: {report:?}"
            );
        })
        .unwrap();
    }
}
