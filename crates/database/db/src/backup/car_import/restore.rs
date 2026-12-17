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
//! blocks follow, are stored as they arrive and merged from its heads once
//! the next record comes. A head the file holds only later, a chunk's
//! delete, is merged when it arrives, once the document before it is
//! merged. Collection records and relationships close the file, and once its
//! trailer and seek table check out the import is recorded.
//!
//! Memory: the import holds the prelude (bounded), one store write of
//! blocks and keys ([`PUT_BLOCKS`], [`PUT_BYTES`]), signatures whose block
//! has not come ([`SIGNATURES`]), the heads named but not yet held
//! ([`AWAITED`]), the `@branchable` collections its version records name and
//! one batch of relationships; a file past a bound is refused, and so is a
//! collection record for a collection those records do not hold as
//! `@branchable`.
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
//! the node holds changes nothing. A recorded backup applies nothing.

use std::sync::Arc;

use identity::Identity as _;

use blockstore::{Blockstore, DefraBlockstore};
use car::record::{LensState, PolicyState, RelationshipState, StateRecord, VersionState};
use car::{ArchiveReader, BackupKind, Event, HeaderRecord, ReaderOptions, Record};
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, Encryption, Signature};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use defra_core::RequestContext;
use rapidhash::{HashMapExt, RapidHashMap, RapidHashSet};
use storage::corekv::Key as _;
use storage::keys::blockstore::{BlockstoreKey, ToMergeIndexKey};
use storage::stores::blockstore::{import_marker_value, marker_imported, marker_time, now_unix};

use super::{record, run, state};
use crate::backup::BackupError;
use crate::merge::acp_merge_handler::AcpCompositeMergeHook;
use crate::merge::{DbMergeHandler, MergeError};
use crate::DB;

/// Blocks held for one store write at most.
const PUT_BLOCKS: usize = 256;
/// Bytes held for one store write at most.
const PUT_BYTES: usize = 4 << 20;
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
    /// an earlier one: it is merged as the backup says. A document the node
    /// held before is merged as a peer's change would be
    /// (`defra.backup.car.import.populated`).
    created: bool,
}

/// The document or collection a head the file holds later belongs to.
struct Owner {
    doc_id: String,
    collection_id: String,
    created: bool,
}

/// One import's progress through its file.
pub(super) struct Restore {
    database: Arc<DB>,
    /// Stores blocks marked unmerged until they are marked merged: the
    /// definitions and every block of the body.
    blockstore: Arc<DefraBlockstore>,
    /// Stores blocks as merged: the lens blocks.
    plain: DefraBlockstore,
    /// A handler of the restore's own, with no peer, key service or
    /// re-drive, for what this backup creates.
    handler: DbMergeHandler<DefraBlockstore>,
    /// The same with a peer's access checks, for documents the node held
    /// before the import.
    judged: DbMergeHandler<DefraBlockstore>,
    /// The caller, whose `backup-import` permission each write transaction
    /// checks again.
    caller: RequestContext,
    /// The node's identity, for the import's definition and lens changes.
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
    policies: Vec<PolicyState>,
    lenses: Vec<LensState>,
    /// Bytes and records of the prelude held.
    prelude_bytes: usize,
    prelude_records: usize,
    /// Signatures whose block has not arrived.
    signatures: RapidHashMap<Cid, Signature>,
    /// Blocks waiting for one store write.
    puts: Vec<(Cid, Vec<u8>)>,
    /// Encryption blocks waiting for that write.
    keys: Vec<(Cid, Vec<u8>)>,
    put_bytes: usize,
    /// Marks of what this backup created, and the pending marks of the
    /// blocks held, waiting for that write.
    marks: Vec<Vec<u8>>,
    span: Option<Span>,
    /// Heads a record named that the file had not held by its span's end.
    awaited: RapidHashMap<Cid, Owner>,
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
        let judged = DbMergeHandler::new_with_max_merge_depth(
            Arc::clone(database),
            Arc::clone(&blockstore),
            database.options().max_merge_depth(),
        );
        judged.set_composite_merge_hook(peer_checks(database));
        Ok(Self {
            handler: DbMergeHandler::new_with_max_merge_depth(
                Arc::clone(database),
                Arc::clone(&blockstore),
                database.options().max_merge_depth(),
            ),
            judged,
            caller: caller.clone(),
            context: state::node_context(database),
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
            keys: Vec::new(),
            put_bytes: 0,
            marks: Vec::new(),
            span: None,
            awaited: RapidHashMap::new(),
            relationships: Vec::new(),
        })
    }

    /// Restores the next bytes of the file, of any length: the reader takes
    /// them a frame's room at a time, each frame's events applied before the
    /// next is read.
    pub(super) async fn feed(&mut self, mut bytes: &[u8]) -> crate::Result<()> {
        while !bytes.is_empty() {
            let room = crate::backup::car_check::take(self.reader.input_room(), bytes.len());
            let (now, rest) = bytes.split_at(room);
            self.reader.feed(now).map_err(BackupError::from)?;
            self.drain().await?;
            bytes = rest;
        }
        Ok(())
    }

    /// Restores the end of the file and records the import.
    pub(super) async fn end(mut self) -> crate::Result<()> {
        self.reader.end();
        self.drain().await?;
        let (Some(header), Some(trailer)) = (self.header, self.trailer) else {
            return Err(BackupError::Archive(car::Error::Truncated).into());
        };
        if self.recorded.is_some() {
            return Ok(());
        }
        if let Some(head) = self.awaited.keys().next() {
            return Err(BackupError::MissingHead(*head).into());
        }
        record::record(&self.caller, &self.database, header, trailer).await
    }

    async fn drain(&mut self) -> crate::Result<()> {
        while let Some(event) = self.reader.next_event().map_err(BackupError::from)? {
            match event {
                Event::Header(header) => self.header(header).await?,
                Event::Trailer { cid: trailer, .. } => {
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
                            self.flush_relationships().await?;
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
        self.stage = Stage::Prelude;
        if let Some(recorded) = record::imported(&self.database, &root).await? {
            self.recorded = Some(recorded);
            return Ok(());
        }
        if header.kind == BackupKind::Incremental {
            for parent in &header.parents {
                if !record::imported_trailer(&self.database, parent).await? {
                    return Err(BackupError::MissingParent(*parent).into());
                }
            }
            return Err(BackupError::IncrementalImport.into());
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
                if let Some(head) = doc
                    .heads
                    .iter()
                    .find(|head| self.awaited.contains_key(head))
                {
                    return Err(BackupError::RepeatedHead(*head).into());
                }
                let created = self.created(&doc.genesis).await?;
                self.span = Some(Span {
                    collection_id: doc.collection_id.to_string(),
                    genesis: Some(doc.genesis),
                    heads: doc.heads,
                    created,
                });
            }
            Record::Coll(coll) => {
                self.body().await?;
                if !self.branchable.contains(&coll.collection_id) {
                    return Err(BackupError::ForeignCollectionRecord(coll.collection_id).into());
                }
                if let Some(head) = coll
                    .heads
                    .iter()
                    .find(|head| self.awaited.contains_key(head))
                {
                    return Err(BackupError::RepeatedHead(*head).into());
                }
                self.span = Some(Span {
                    collection_id: coll.collection_id.to_string(),
                    genesis: None,
                    heads: coll.heads,
                    created: true,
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
    /// creates: the node has not merged it and no other caller holds its
    /// genesis mark, or an earlier run of this import created it for this
    /// caller. Its genesis is marked created in the next store write, before
    /// any of its blocks is stored, so a run cut short after storing them
    /// still knows the document as this backup's.
    async fn created(&mut self, genesis: &Cid) -> crate::Result<bool> {
        let held = self
            .blockstore
            .is_merged(genesis)
            .await
            .map_err(BackupError::from)?;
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
        record::has_genesis_mark(&self.database, &header, genesis, &self.caller).await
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
                self.put_bytes += bytes.len();
                self.keys.push((cid, bytes));
                self.flush_when_full().await
            }
            Stage::Body => {
                self.put_bytes += bytes.len();
                let owner = self.awaited.remove(&cid);
                self.puts.push((cid, bytes));
                match owner {
                    Some(owner) => self.merge_awaited(cid, owner).await,
                    None => self.flush_when_full().await,
                }
            }
        }
    }

    async fn flush_when_full(&mut self) -> crate::Result<()> {
        if self.puts.len() + self.keys.len() >= PUT_BLOCKS || self.put_bytes >= PUT_BYTES {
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
        self.span().await
    }

    /// Stores the blocks held, then ends the document or collection whose
    /// blocks were arriving, if one was: merges its heads the file held,
    /// newest state from its stored history.
    async fn span(&mut self) -> crate::Result<()> {
        self.flush().await?;
        let Some(mut span) = self.span.take() else {
            return Ok(());
        };
        let doc_id = match &span.genesis {
            Some(genesis) => {
                let Some(bytes) = self
                    .blockstore
                    .get(genesis)
                    .await
                    .map_err(BackupError::from)?
                else {
                    return Err(BackupError::MissingHead(*genesis).into());
                };
                let block = Block::from_dag_cbor(&bytes)
                    .map_err(|_| BackupError::UndecodableBlock(*genesis))?;
                let doc_id = self
                    .handler
                    .resolve_composite_doc_id(genesis, &block, 0)
                    .await?;
                if span.created {
                    let header = self
                        .header
                        .ok_or(BackupError::Archive(car::Error::NotABackup))?;
                    // The mark just flushed may have been left for another
                    // caller: this import cannot then claim the document or
                    // mark its DocID, and merges it as a document the node
                    // already holds.
                    if record::has_genesis_mark(&self.database, &header, genesis, &self.caller)
                        .await?
                    {
                        self.marks.push(record::doc_mark(&header, &doc_id));
                    } else {
                        span.created = false;
                    }
                }
                doc_id
            }
            None => String::new(),
        };
        for head in &span.heads {
            let held = self.blockstore.get(head).await.map_err(BackupError::from)?;
            let Some(bytes) = held else {
                if self.awaited.contains_key(head) {
                    return Err(BackupError::RepeatedHead(*head).into());
                }
                if self.awaited.len() >= AWAITED {
                    return Err(BackupError::TooManyAwaited(AWAITED).into());
                }
                self.awaited.insert(
                    *head,
                    Owner {
                        doc_id: doc_id.clone(),
                        collection_id: span.collection_id.clone(),
                        created: span.created,
                    },
                );
                continue;
            };
            let owner = Owner {
                doc_id: doc_id.clone(),
                collection_id: span.collection_id.clone(),
                created: span.created,
            };
            self.merge_head(*head, &bytes, &owner).await?;
        }
        workers::yield_now().await;
        Ok(())
    }

    /// Merges a head the file held after its record's span ended, as it
    /// arrives: the document before it is merged first, as the head may
    /// depend on it (a chunk's delete on its parent's commit), and its
    /// history is stored, so it is merged alone.
    async fn merge_awaited(&mut self, cid: Cid, owner: Owner) -> crate::Result<()> {
        self.span().await?;
        let bytes = self
            .blockstore
            .get(&cid)
            .await
            .map_err(BackupError::from)?
            .ok_or(BackupError::MissingHead(cid))?;
        self.merge_head(cid, &bytes, &owner).await
    }

    /// Merges the head `head`, then marks merged what it applied. A field's
    /// head is applied by the composite that links it, so it is not merged
    /// here. A head the node applied already, in an earlier run or from a
    /// peer, is merged all the same: the merge handler's applied keys make
    /// that merge apply and check nothing, and the walk that marks what it
    /// applied stops at the merged head.
    async fn merge_head(&self, head: Cid, bytes: &[u8], owner: &Owner) -> crate::Result<()> {
        if field_head(bytes) {
            return Ok(());
        }
        let metadata = BlockMetadata::restore(&owner.doc_id, &owner.collection_id, &self.creator);
        merge(self.handler_for(owner.created), &head, bytes, metadata).await?;
        self.settle(head, !owner.doc_id.is_empty()).await
    }

    /// Marks merged the blocks the head `head` applied, now that its merge
    /// committed: the head, and each block it links that the node holds
    /// unmerged, a commit's signature included, with its pending mark
    /// cleared. A block already merged ends the walk there: what it links
    /// was merged with it. A `document` head applies its document's history;
    /// a collection's head applies the collection's own blocks and not the
    /// document commits they name, which their documents' heads apply. One
    /// no head of the backup applies, a purged document's, stays unmerged for
    /// a peer's history to apply.
    async fn settle(&self, head: Cid, document: bool) -> crate::Result<()> {
        let mut walk = vec![head];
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
            if batch.len() >= PUT_BLOCKS {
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
                    run::allowed_in(&caller, &database, txn).await?;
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

    fn handler_for(&self, created: bool) -> &DbMergeHandler<DefraBlockstore> {
        match created {
            true => &self.handler,
            false => &self.judged,
        }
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
        let keys = Arc::new(std::mem::take(&mut self.keys));
        let marks = Arc::new(std::mem::take(&mut self.marks));
        let (caller, database) = (self.caller.clone(), Arc::clone(&self.database));
        self.database
            .transact_db(move |txn| {
                let (puts, keys, marks) =
                    (Arc::clone(&puts), Arc::clone(&keys), Arc::clone(&marks));
                let (caller, database) = (caller.clone(), Arc::clone(&database));
                Box::pin(async move {
                    run::allowed_in(&caller, &database, txn).await?;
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

    async fn flush_relationships(&mut self) -> crate::Result<()> {
        if self.relationships.is_empty() {
            return Ok(());
        }
        self.flush().await?;
        let header = self
            .header
            .ok_or(BackupError::Archive(car::Error::NotABackup))?;
        let relationships = std::mem::take(&mut self.relationships);
        state::store_relationships(
            &self.caller,
            &self.database,
            header,
            &self.branchable,
            relationships,
        )
        .await
    }
}

/// The checks a peer's merge makes on a document the node holds: its
/// signer's permission to change a protected document.
fn peer_checks(database: &Arc<DB>) -> Arc<AcpCompositeMergeHook> {
    let identity = database
        .node_identity()
        .and_then(|identity| identity.did().ok().map(acp::Identity::from));
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    // Strict access stays off, so no replica is planned and every frame is
    // a gate: a restore registers nothing with a remote provider.
    let hook = Arc::new(AcpCompositeMergeHook::new(identity));
    if let Some(provider) = database.document_acp() {
        hook.set_document_acp(Arc::clone(provider));
    }
    hook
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
    handler: &DbMergeHandler<DefraBlockstore>,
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
}
