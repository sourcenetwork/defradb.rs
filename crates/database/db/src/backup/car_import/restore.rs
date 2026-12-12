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
//! ([`AWAITED`]) and one batch of relationships; a file past a bound is
//! refused.
//!
//! Resume (`proofs/tla/BackupRestoreResume.tla`): a head is stored marked
//! unmerged, merged and then marked merged, so a run cut short leaves a
//! prefix merged and its next run skips every head already marked; a store
//! write of a block the node holds changes nothing. A block that is no head
//! is stored as merged: the merge handler decides what history it applies
//! from its own applied keys, never from that mark, so only heads need one.
//! A recorded backup applies nothing.

use std::sync::Arc;

use identity::Identity as _;

use blockstore::{Blockstore, DefraBlockstore};
use car::record::{LensState, PolicyState, RelationshipState, StateRecord, VersionState};
use car::{ArchiveReader, BackupKind, Event, HeaderRecord, ReaderOptions, Record};
use cid::Cid;
use defra_core::block::{Block, Encryption, Signature};
use defra_core::merge::{BlockMetadata, MergeHandler, MergeOutcome};
use defra_core::RequestContext;
use rapidhash::{HashMapExt, RapidHashMap};
use storage::corekv::Store;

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
pub(super) struct Restore<S>
where
    S: Store + 'static,
{
    database: Arc<DB<S>>,
    /// Stores blocks marked unmerged until they are marked merged: heads and
    /// definitions.
    blockstore: Arc<DefraBlockstore<S>>,
    /// Stores blocks as merged: every block that is no head.
    plain: DefraBlockstore<S>,
    /// A handler of the restore's own, with no peer, key service or
    /// re-drive, for what this backup creates.
    handler: DbMergeHandler<S, DefraBlockstore<S>>,
    /// The same with a peer's access checks, for documents the node held
    /// before the import.
    judged: DbMergeHandler<S, DefraBlockstore<S>>,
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
    policies: Vec<PolicyState>,
    lenses: Vec<LensState>,
    /// Bytes and records of the prelude held.
    prelude_bytes: usize,
    prelude_records: usize,
    /// Signatures whose block has not arrived.
    signatures: RapidHashMap<Cid, Signature>,
    /// Blocks waiting for one store write, each with whether it is a head.
    puts: Vec<(Cid, Vec<u8>, bool)>,
    /// Encryption blocks waiting for that write.
    keys: Vec<(Cid, Vec<u8>)>,
    put_bytes: usize,
    /// Marks of what this backup created, waiting for that write.
    marks: Vec<Vec<u8>>,
    span: Option<Span>,
    /// Heads a record named that the file had not held by its span's end.
    awaited: RapidHashMap<Cid, Owner>,
    relationships: Vec<RelationshipState>,
    local_acp: bool,
}

impl<S> Restore<S>
where
    S: Store + 'static,
{
    pub(super) fn new(caller: &RequestContext, database: &Arc<DB<S>>) -> crate::Result<Self> {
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
    /// creates: the node has not merged it, or an earlier run of this
    /// import created it. Its genesis is marked created in the next store
    /// write, before any of its blocks is stored, so a run cut short after
    /// storing them still knows the document as this backup's.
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
            self.marks.push(record::genesis_mark(&header, genesis));
            return Ok(true);
        }
        record::has_genesis_mark(&self.database, &header, genesis).await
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
                let head = owner.is_some()
                    || self
                        .span
                        .as_ref()
                        .is_some_and(|span| span.heads.contains(&cid));
                self.puts.push((cid, bytes, head));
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
        state::name_policies(&self.caller, &self.database, &versions).await?;
        state::activate(&self.caller, &self.database, &self.context, &versions).await
    }

    /// Ends the prelude and the lenses, if they have not ended: the lens
    /// blocks are stored, so the migrations are set.
    async fn body(&mut self) -> crate::Result<()> {
        self.prelude().await?;
        if self.stage == Stage::Lenses {
            self.stage = Stage::Body;
            let lenses = std::mem::take(&mut self.lenses);
            state::set_lenses(&self.database, &self.plain, &self.context, lenses).await?;
        }
        self.span().await
    }

    /// Stores the blocks held, then ends the document or collection whose
    /// blocks were arriving, if one was: merges its heads the file held,
    /// newest state from its stored history.
    async fn span(&mut self) -> crate::Result<()> {
        self.flush().await?;
        let Some(span) = self.span.take() else {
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
                    self.marks.push(record::doc_mark(&header, &doc_id));
                }
                doc_id
            }
            None => String::new(),
        };
        let mut merged = Vec::with_capacity(span.heads.len());
        for head in &span.heads {
            let held = self.blockstore.get(head).await.map_err(BackupError::from)?;
            let Some(bytes) = held else {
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
            if self
                .blockstore
                .is_merged(head)
                .await
                .map_err(BackupError::from)?
            {
                continue;
            }
            let metadata = BlockMetadata::restore(&doc_id, &span.collection_id, &self.creator);
            merge(self.handler_for(span.created), head, &bytes, metadata).await?;
            merged.push(*head);
        }
        self.blockstore
            .mark_batch_as_merged(&merged)
            .await
            .map_err(BackupError::from)?;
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
        let metadata = BlockMetadata::restore(&owner.doc_id, &owner.collection_id, &self.creator);
        merge(self.handler_for(owner.created), &cid, &bytes, metadata).await?;
        self.blockstore
            .mark_batch_as_merged(&[cid])
            .await
            .map_err(BackupError::from)?;
        Ok(())
    }

    fn handler_for(&self, created: bool) -> &DbMergeHandler<S, DefraBlockstore<S>> {
        match created {
            true => &self.handler,
            false => &self.judged,
        }
    }

    /// Writes what is held: first, in one transaction that checks the
    /// caller may still import, the encryption blocks and the marks of what
    /// this backup created; then the blocks, heads marked unmerged.
    ///
    /// Keys go first so that a head is never stored without the key its
    /// merge needs. While a head is stored and not yet merged, the node's
    /// governance sweep (`sweep_unmerged_governed`, which re-drives the
    /// unmerged composites of governed collections once a merge validator is
    /// installed) may merge it first, through a peer's path: with its key
    /// and history in place that merge applies what the restore's would,
    /// and the restore's own merge then finds it applied. No other path
    /// merges the import's blocks: the restore's handlers are its own, and
    /// a block that is no head is stored merged, outside the unmerged index.
    async fn flush(&mut self) -> crate::Result<()> {
        if self.puts.is_empty() && self.keys.is_empty() && self.marks.is_empty() {
            return Ok(());
        }
        let keys = Arc::new(std::mem::take(&mut self.keys));
        let marks = Arc::new(std::mem::take(&mut self.marks));
        let (caller, database) = (self.caller.clone(), Arc::clone(&self.database));
        self.database
            .transact_db(move |txn| {
                let (keys, marks) = (Arc::clone(&keys), Arc::clone(&marks));
                let (caller, database) = (caller.clone(), Arc::clone(&database));
                Box::pin(async move {
                    run::allowed_in(&caller, &database, txn).await?;
                    let encstore = txn.encstore()?;
                    for (cid, bytes) in keys.iter() {
                        encstore.set(&cid.to_bytes(), bytes).await?;
                    }
                    let systemstore = txn.systemstore()?;
                    for mark in marks.iter() {
                        systemstore.set(mark, &[]).await?;
                    }
                    Ok(())
                })
            })
            .await?;
        let (heads, rest): (Vec<_>, Vec<_>) = self.puts.iter().partition(|(_, _, head)| *head);
        for (store, blocks) in [(&*self.blockstore, heads), (&self.plain, rest)] {
            if blocks.is_empty() {
                continue;
            }
            let blocks: Vec<(&Cid, &[u8])> = blocks
                .iter()
                .map(|(cid, bytes, _)| (cid, bytes.as_slice()))
                .collect();
            store.put_many(&blocks).await.map_err(BackupError::from)?;
        }
        self.puts.clear();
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
        state::store_relationships(&self.caller, &self.database, header, relationships).await
    }
}

/// The checks a peer's merge makes on a document the node holds: its
/// signer's permission to change a protected document.
fn peer_checks<S>(database: &Arc<DB<S>>) -> Arc<AcpCompositeMergeHook>
where
    S: Store + 'static,
{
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

/// Merges one block the import stored through `handler`.
async fn merge<S>(
    handler: &DbMergeHandler<S, DefraBlockstore<S>>,
    cid: &Cid,
    bytes: &[u8],
    metadata: BlockMetadata<'_>,
) -> crate::Result<()>
where
    S: Store + 'static,
{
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
