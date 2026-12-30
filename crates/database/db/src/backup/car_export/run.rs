//! The export task: authorize, check, then write the file in the order an
//! import needs it (`defra.backup.car.format.order`), all from one snapshot
//! (`proofs/tla/BackupSnapshot.tla`).
//!
//! The file is the header, every covered collection's definition blocks,
//! the state records (versions, policies, lenses), the lens blocks, the
//! chunk documents without their deletes, the other documents, the chunk
//! deletes, every `@branchable` collection's record and history (the
//! history of a document purged from it just before the first collection
//! block that names it), the relationships, and the trailer. A document is its doc record, then its
//! encryption blocks, then its other blocks oldest first.
//!
//! Authorization is decided in the snapshot too: whether node access control
//! is enabled and what the caller holds are read in the export's
//! transaction before anything else is. Each document is walked twice: once
//! to check it is whole, and once, holding its bytes, to write it; a long
//! history's segments are walked a third time (`document.rs`). A pass
//! over the documents stops at the next document once the caller drops its
//! stream, even before the file's first byte. Every state record is checked
//! against what the writer admits before the caller hears the export may go
//! on, so a state record too large to back up (`defra.backup.car.format.state`)
//! is refused before the file's first byte, as every other refusal is; the
//! file itself is streamed, holding nothing.

use std::sync::Arc;

use acp::nac::NodePermission;
use car::{
    ArchiveWriter, BackupKind, CollRecord, DocRecord, HeaderRecord, Record, StateRecord,
    WriterOptions,
};
use cid::Cid;
use datastore::NamespaceView;
use defra_core::block::{Block, CrdtDelta, DocumentStatus};
use defra_core::RequestContext;
use futures::future::{select, Either};
use rapidhash::{RapidHashMap, RapidHashSet};

use super::blocks::Blocks;
use super::chain::{self, Chain, ChainView};
use super::dag::{CollectionHistory, PurgedHistory};
use super::diff;
use super::docs::{chunks, heads, others, Docs, Wants};
use super::document::{deletes, segment, walk, Keep, Shape, Walk};
use super::pages::Pages;
use super::scope::{resolve, Scope};
use super::state::{lenses, policies, versions, Lens};
use super::stream::{Output, Stop};
use super::{dag, ExportOptions};
use crate::backup::access::authorize;
use crate::backup::BackupError;
use crate::backup::{ExportGate, ExportStep};
use crate::txn::DbTxn;
use crate::{DevelopmentOperation, DB};

/// How many relationships are written between yields.
const RELATIONSHIP_SLICE: usize = 64;

/// Whether a test asked the export to write every history links-first, the
/// shape a history whose links break the key order gets
/// (`defra.backup.car.incremental.contents`).
#[cfg(any(test, feature = "testing"))]
fn forced_unordered(options: &ExportOptions) -> bool {
    options.force_unordered
}

#[cfg(not(any(test, feature = "testing")))]
fn forced_unordered(_options: &ExportOptions) -> bool {
    false
}

/// Runs the export `options` asks for, as the identity acting in `context`,
/// writing the file to `output`.
pub(super) async fn run(
    context: &RequestContext,
    database: &Arc<DB>,
    options: &ExportOptions,
    output: Output,
) {
    if let Err(Stop::Failed(error)) = export(context, database, options, &output).await {
        output.fail(error);
    }
    if let Some(gate) = &database.options().backup_export_gate {
        gate.ended();
    }
}

async fn export(
    context: &RequestContext,
    database: &Arc<DB>,
    options: &ExportOptions,
    output: &Output,
) -> Result<(), Stop> {
    let txn = database.new_txn(true).await?;
    let written = export_in(context, database, options, output, &txn).await;
    let _ = txn.discard();
    written
}

async fn export_in(
    context: &RequestContext,
    database: &Arc<DB>,
    options: &ExportOptions,
    output: &Output,
    txn: &DbTxn,
) -> Result<(), Stop> {
    // With node access control, `backup-export`; else development mode
    // (`defra.backup.car.access`), decided in the export's snapshot.
    authorize(
        context,
        database,
        txn,
        NodePermission::BackupExport,
        DevelopmentOperation::BackupExport,
    )
    .await?;
    let snapshot = Snapshot::of(txn)?;
    let scope = resolve(txn, &snapshot.systemstore, &options.collections).await?;
    write(database, options, output, &snapshot, &scope).await
}

/// The stores of the export's one snapshot.
struct Snapshot {
    blocks: Blocks,
    headstore: NamespaceView,
    systemstore: NamespaceView,
    acpstore: NamespaceView,
}

impl Snapshot {
    fn of(txn: &DbTxn) -> crate::Result<Self> {
        Ok(Self {
            blocks: Blocks::new(txn.blockstore()?, txn.encstore()?),
            headstore: txn.headstore()?,
            systemstore: txn.systemstore()?,
            acpstore: txn.acpstore()?,
        })
    }
}

/// What the export reads before it writes: small, and complete before the
/// caller hears the export may go on.
struct Prepared {
    definitions: Vec<Cid>,
    versions: Vec<car::record::VersionState>,
    policies: Vec<car::record::PolicyState>,
    lenses: Vec<Lens>,
    lens_blocks: Vec<Cid>,
    collections: Vec<CollectionPlan>,
}

/// A `@branchable` collection's heads and its history's first walk.
struct CollectionPlan {
    id: Cid,
    /// Its name, for a refusal that names what it could not write
    /// (`defra.backup.car.export.pruned`).
    name: String,
    heads: Vec<Cid>,
    history: CollectionHistory,
    /// The chain's heads for it, when this is an incremental: `None` writes
    /// the collection's whole history.
    parent_heads: Option<Vec<Cid>>,
}

async fn write(
    database: &DB,
    options: &ExportOptions,
    output: &Output,
    snapshot: &Snapshot,
    scope: &Scope,
) -> Result<(), Stop> {
    let gate = database.options().backup_export_gate.as_deref();
    // An incremental's chain, checked from its headers before the file's first
    // byte (`defra.backup.car.incremental`). `None` writes a full backup.
    let mut chain = match &options.parent {
        Some(parent) => Some(chain::check(
            parent,
            &options.collections,
            database.peer_id(),
        )?),
        None => None,
    };
    if let Some(chain) = chain.as_mut() {
        chain.read_collections().await?;
    }
    let prepared = prepare(snapshot, scope, options, chain.as_ref(), output, gate).await?;
    let states: Vec<StateRecord> = prepared
        .versions
        .into_iter()
        .map(StateRecord::Version)
        .chain(prepared.policies.into_iter().map(StateRecord::Policy))
        .chain(
            prepared
                .lenses
                .into_iter()
                .map(|lens| StateRecord::Lens(lens.record)),
        )
        .collect();
    for state in &states {
        car::check_state(state)?;
    }
    check_documents(snapshot, scope, options, chain.as_ref(), output, gate).await?;
    // What an unfinished import created awaits its owner here: the file
    // carries each such record, and its header names the major a reader of
    // major 1 alone refuses, so no importer opens what the record keeps
    // closed (`defra.backup.car.format.state`).
    let awaits = write_awaited(snapshot, scope, None).await?;
    output.ready();

    let mut writer = ArchiveWriter::new(WriterOptions::default())?;
    let (kind, parents) = match &chain {
        Some(chain) => (BackupKind::Incremental, chain.trailers.clone()),
        None => (BackupKind::Full, Vec::new()),
    };
    let header = HeaderRecord::new(
        kind,
        now_ms(),
        options.collections.clone(),
        database.peer_id().to_owned(),
        parents,
    );
    let header = match awaits {
        true => header.with_awaited(),
        false => header,
    };
    output.push(writer.header(&header)?).await?;
    for cid in &prepared.definitions {
        write_block(&snapshot.blocks, &mut writer, output, cid).await?;
    }
    for state in states {
        output.push(writer.record(&Record::State(state))?).await?;
    }
    for cid in &prepared.lens_blocks {
        write_block(&snapshot.blocks, &mut writer, output, cid).await?;
    }
    write_documents(
        snapshot,
        scope,
        &mut writer,
        output,
        Part::Chunks,
        chain.as_ref(),
        options,
    )
    .await?;
    write_documents(
        snapshot,
        scope,
        &mut writer,
        output,
        Part::Others,
        chain.as_ref(),
        options,
    )
    .await?;
    write_chunk_deletes(snapshot, scope, &mut writer, output, chain.as_ref()).await?;
    write_collections(snapshot, scope, prepared.collections, &mut writer, output).await?;
    write_relationships(snapshot, scope, &mut writer, output).await?;
    write_awaited(snapshot, scope, Some((&mut writer, output))).await?;
    // The node identity seals the trailer (`defra.backup.car.seal`): a node
    // without one writes a file with no seal. A node whose identity is a
    // registered remote signer seals through it, so its file is sealed like
    // any node with an identity, and the export fails rather than writing an
    // unsealed file the node meant to seal.
    let claims = writer.claims()?;
    // A remote signer may wait for a service this process cannot reach: the
    // caller dropping its stream abandons the signing future, so the export's
    // transaction is discarded rather than retained until the signer answers.
    let signing = std::pin::pin!(crate::backup::seal::seal_with(database, &claims));
    let gone = std::pin::pin!(output.gone_wait());
    let seal = match select(signing, gone).await {
        Either::Left((seal, _)) => seal?,
        Either::Right(_) => return Err(Stop::Gone),
    };
    let finish = writer.finish_with(seal.as_ref())?;
    output.finish(finish.chunks).await?;
    Ok(())
}

/// Reads what the export writes before its documents, and walks every
/// `@branchable` collection's history and the purged history it links, so a
/// block missing from them, or a key in them the export was not asked to
/// include, is refused before the file starts.
async fn prepare(
    snapshot: &Snapshot,
    scope: &Scope,
    options: &ExportOptions,
    chain: Option<&Chain>,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<Prepared, Stop> {
    let mut written = RapidHashSet::default();
    let mut definitions = Vec::new();
    for collection in &scope.collections {
        let roots: Vec<Cid> = collection
            .versions
            .iter()
            .map(|version| super::scope::parse_cid(&version.version_id))
            .collect::<crate::Result<_>>()?;
        definitions.extend(dag::links_first(&snapshot.blocks, &roots, &mut written).await?);
    }
    let lenses = lenses(&snapshot.blocks, scope).await?;
    let mut lens_blocks = Vec::new();
    for lens in &lenses {
        lens_blocks.extend(dag::links_first(&snapshot.blocks, &[lens.config], &mut written).await?);
    }
    let mut collections = Vec::new();
    let mut selected_keys = false;
    // The chain's collection entries, read once before the documents and held
    // one entry a collection.
    let parent_colls = match chain {
        Some(chain) => chain.collections().clone(),
        None => RapidHashMap::default(),
    };
    for collection in scope.collections.iter().filter(|c| c.branchable) {
        let heads =
            crate::block::heads::live_collection_heads(&snapshot.headstore, collection.short_id)
                .await?
                .live;
        let parent_heads = parent_colls.get(&collection.id).cloned();
        let history = match &parent_heads {
            Some(parent_heads) if chain::same_heads(parent_heads, &heads) => {
                // Unchanged: its entry is written, none of its blocks.
                CollectionHistory::Segmented(Vec::new())
            }
            _ => {
                let carried = match &parent_heads {
                    Some(parent) => {
                        match diff::carried(&snapshot.blocks, &heads, parent).await? {
                            Some(carried) => Some(carried),
                            // The chain's blocks went with the collection's
                            // older commits: its history was pruned.
                            None => {
                                return Err(BackupError::PrunedHistory(vec![collection
                                    .name
                                    .clone()])
                                .into())
                            }
                        }
                    }
                    None => None,
                };
                let mut purged = PurgedHistory::new(
                    &snapshot.blocks,
                    &snapshot.systemstore,
                    scope,
                    carried.as_ref(),
                );
                let history = dag::plan_collection(
                    &snapshot.blocks,
                    &heads,
                    carried.as_ref(),
                    &mut purged,
                    output,
                    gate,
                )
                .await?;
                selected_keys |= purged.keys;
                history
            }
        };
        collections.push(CollectionPlan {
            id: collection.id,
            name: collection.name.clone(),
            heads,
            history,
            parent_heads,
        });
    }
    if selected_keys && !options.include_keys {
        return Err(BackupError::PlaintextKeys.into());
    }
    Ok(Prepared {
        collections,
        definitions,
        versions: versions(scope)?,
        policies: policies(&snapshot.acpstore, scope, options.collections.is_empty()).await?,
        lenses,
        lens_blocks,
    })
}

/// Refuses documents whose history is not whole, every one named in DocID
/// order (`defra.backup.car.export.pruned`), then documents whose encryption
/// keys are missing, named the same way (`defra.backup.car.export.missing_keys`),
/// then encryption keys the export was not asked to include
/// (`defra.backup.car.export.keys`).
///
/// Only the documents the file writes are walked, and only the blocks it
/// writes for them: a full backup writes every document, but an incremental
/// writes a document the chain holds as the node has it neither entry nor
/// block (`defra.backup.car.incremental.contents`), so its history and keys are
/// the chain's and neither is read. Telling the two apart reads every covered
/// document's heads once, so the check scans the documents the store holds;
/// after that scan the links walked cost the change, not the store
/// (`defra.backup.car.export.stream`), and a pruned history is refused only
/// when the file reaches one
/// (`defra.backup.car.export.pruned`).
async fn check_documents(
    snapshot: &Snapshot,
    scope: &Scope,
    options: &ExportOptions,
    chain: Option<&Chain>,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<(), Stop> {
    let mut pruned = Vec::new();
    let mut missing_keys = Vec::new();
    let mut keys = false;
    // Each part is a separate scan, a view of its own, as the writes do
    // (`defra.backup.car.format.order`).
    for wants in [chunks as Wants, others as Wants] {
        let ids: RapidHashSet<Cid> = scope
            .collections
            .iter()
            .filter(|collection| wants(collection))
            .map(|collection| collection.id)
            .collect();
        let mut view = chain.map(|chain| ChainView::new(chain, ids));
        let mut docs = Docs::new(snapshot.systemstore.clone(), scope, wants);
        while let Some(doc) = docs.next().await? {
            if let Some(gate) = gate {
                gate.enter(ExportStep::Document, Box::pin(output.gone_wait()))
                    .await;
            }
            output.gone()?;
            if let Some(view) = view.as_mut() {
                while view.purged_before(&doc.doc_id).await?.is_some() {}
            }
            let heads = heads(&snapshot.headstore, doc.short_id).await?;
            if heads.is_empty() {
                continue;
            }
            let parent = match view.as_mut() {
                Some(view) => view.doc(&doc.doc_id).await?,
                None => None,
            };
            if let Some(view) = view.as_mut() {
                view.advance_doc(&doc.doc_id);
            }
            // Unchanged: no entry and no block of its own, so nothing to check.
            if parent
                .as_ref()
                .is_some_and(|parent| chain::same_heads(&parent.heads, &heads))
            {
                workers::yield_now().await;
                continue;
            }
            // The diff runs before the walk, but a block it cannot read is a
            // pruned history, not a miss (`defra.backup.car.export.pruned`):
            // what the chain holds was removed from this node with the rest of
            // the document's older commits.
            let carried = match &parent {
                Some(parent) => match diff::carried(&snapshot.blocks, &heads, &parent.heads).await?
                {
                    Some(carried) => Some(carried),
                    None => {
                        pruned.push(doc.doc_id);
                        workers::yield_now().await;
                        continue;
                    }
                },
                None => None,
            };
            match walk(
                &snapshot.blocks,
                &heads,
                Keep::Keys,
                carried.as_ref(),
                forced_unordered(options),
            )
            .await?
            {
                Walk::Pruned => pruned.push(doc.doc_id),
                Walk::MissingKeys => missing_keys.push(doc.doc_id),
                // Only a key the write would carry needs `--include-keys`: a
                // key the chain already holds is filtered out as it is
                // written (`defra.backup.car.incremental.contents`).
                Walk::Whole(walked) => {
                    keys |= walked.encryptions.iter().any(|cid| {
                        !carried
                            .as_ref()
                            .is_some_and(|carried| !carried.contains(cid))
                    });
                }
            }
            workers::yield_now().await;
        }
    }
    if !pruned.is_empty() {
        pruned.sort();
        return Err(BackupError::PrunedHistory(pruned).into());
    }
    if !missing_keys.is_empty() {
        missing_keys.sort();
        return Err(BackupError::MissingKeys(missing_keys).into());
    }
    if keys && !options.include_keys {
        return Err(BackupError::PlaintextKeys.into());
    }
    Ok(())
}

/// Writes `record` as a headless purge entry for `doc_id`: the chain held the
/// document and the node no longer does.
async fn write_purged(
    writer: &mut ArchiveWriter,
    output: &Output,
    doc_id: String,
    record: DocRecord,
) -> Result<(), Stop> {
    let named = crate::block::builder::derive_doc_id(&record.genesis) != doc_id;
    let record = Record::Doc(DocRecord::new(
        record.genesis,
        record.collection_id,
        Vec::new(),
        named.then_some(doc_id),
    ));
    output.push(writer.record(&record)?).await?;
    Ok(())
}

/// Which documents a pass writes. The file's order
/// (`defra.backup.car.format.order`) puts every chunk document before every
/// other one, so the two are separate passes over the docID map; each skips
/// the other's entries on the map's entry alone, reading no block of them.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    /// Chunk documents, without the composites that delete them.
    Chunks,
    /// Every other document, whole.
    Others,
}

async fn write_documents(
    snapshot: &Snapshot,
    scope: &Scope,
    writer: &mut ArchiveWriter,
    output: &Output,
    part: Part,
    chain: Option<&Chain>,
    options: &ExportOptions,
) -> Result<(), Stop> {
    let wants: Wants = match part {
        Part::Chunks => chunks,
        Part::Others => others,
    };
    // Each pass merge-joins its own DocID-order scan against the chain's
    // entries for its part, from the start
    // (`defra.backup.car.incremental.contents`). A file writes the chunk
    // documents before the others, so the two parts are read apart
    // (`defra.backup.car.format.order`).
    let ids: RapidHashSet<Cid> = scope
        .collections
        .iter()
        .filter(|collection| wants(collection))
        .map(|collection| collection.id)
        .collect();
    let mut view = chain.map(|chain| ChainView::new(chain, ids));
    let mut docs = Docs::new(snapshot.systemstore.clone(), scope, wants);
    while let Some(doc) = docs.next().await? {
        output.gone()?;
        if let Some(view) = view.as_mut() {
            while let Some((purged_id, record)) = view.purged_before(&doc.doc_id).await? {
                write_purged(writer, output, purged_id, record).await?;
            }
        }
        let heads = heads(&snapshot.headstore, doc.short_id).await?;
        if heads.is_empty() {
            continue;
        }
        // An incremental writes no entry for a document the chain leaves as the
        // node has it, and none of its blocks: the document is inherited from
        // the chain (`defra.backup.car.incremental.contents`), so its size
        // follows the change, not the store.
        let parent = match view.as_mut() {
            Some(view) => view.doc(&doc.doc_id).await?,
            None => None,
        };
        if let Some(view) = view.as_mut() {
            view.advance_doc(&doc.doc_id);
        }
        if parent
            .as_ref()
            .is_some_and(|parent| chain::same_heads(&parent.heads, &heads))
        {
            workers::yield_now().await;
            continue;
        }
        let carried = match &parent {
            Some(parent) => match diff::carried(&snapshot.blocks, &heads, &parent.heads).await? {
                Some(carried) => Some(carried),
                // The chain's blocks went with the document's older commits:
                // its history was pruned (`defra.backup.car.export.pruned`).
                None => return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into()),
            },
            None => None,
        };
        let walked = match walk(
            &snapshot.blocks,
            &heads,
            Keep::Bytes,
            carried.as_ref(),
            forced_unordered(options),
        )
        .await?
        {
            Walk::Whole(walked) => walked,
            Walk::Pruned => return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into()),
            Walk::MissingKeys => return Err(BackupError::MissingKeys(vec![doc.doc_id]).into()),
        };
        // A changed document's genesis is often a block the chain holds, which
        // the walk does not carry: the chain's last entry names it then.
        let genesis = walked
            .genesis
            .or_else(|| parent.as_ref().map(|parent| parent.genesis));
        let Some(genesis) = genesis else {
            return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into());
        };
        // A chunk document's `_docID` is its chunk's, not its genesis's, and a
        // reader names a chain's documents by what the entry gives
        // (`defra.backup.car.format`): the entry names it when the genesis does
        // not.
        let named = crate::block::builder::derive_doc_id(&genesis) != doc.doc_id;
        let record = Record::Doc(DocRecord::new(
            genesis,
            doc.collection.id,
            heads.clone(),
            named.then(|| doc.doc_id.clone()),
        ));
        output.push(writer.record(&record)?).await?;
        // A chunk's delete is a composite the parent may hold too; the chunk
        // pass writes none of its blocks, so only its encryptions are
        // filtered here.
        for cid in &walked.encryptions {
            if carried
                .as_ref()
                .is_some_and(|carried| !carried.contains(cid))
            {
                continue;
            }
            let Some(bytes) = snapshot.blocks.encryption(cid).await? else {
                return Err(BackupError::MissingBlock(*cid).into());
            };
            output.push(writer.block(cid, &bytes)?).await?;
        }
        let held_back = match part {
            Part::Chunks => deletes(&snapshot.blocks, &heads).await?,
            Part::Others => RapidHashSet::default(),
        };
        match walked.shape {
            Shape::Held(blocks) => {
                for (cid, bytes) in blocks {
                    if !held_back.contains(&cid) {
                        output.push(writer.block(&cid, &bytes)?).await?;
                    }
                }
            }
            Shape::Segmented(checkpoints) => {
                for index in (0..checkpoints.len()).rev() {
                    for (cid, bytes) in
                        segment(&snapshot.blocks, &checkpoints, index, carried.as_ref()).await?
                    {
                        if !held_back.contains(&cid) {
                            output.push(writer.block(&cid, &bytes)?).await?;
                        }
                    }
                }
            }
            Shape::Unordered(order) => {
                // Written links-first, the blocks the chain holds among them
                // left out as in every other shape: the walk reads one it is
                // not carried only to see its links are the chain's too
                // (`defra.backup.car.incremental.contents`).
                for cid in order {
                    if held_back.contains(&cid)
                        || carried
                            .as_ref()
                            .is_some_and(|carried| !carried.contains(&cid))
                    {
                        continue;
                    }
                    write_block(&snapshot.blocks, writer, output, &cid).await?;
                }
            }
        }
        workers::yield_now().await;
    }
    // The documents the scan ended before: the chain holds them after the last
    // document the node still has, and this node was purged of every one.
    if let Some(view) = view.as_mut() {
        while let Some((doc_id, record)) = view.next_tail_purged().await? {
            write_purged(writer, output, doc_id, record).await?;
        }
    }
    Ok(())
}

/// The composites that delete chunk documents, with their signatures: after
/// every document, so a chunk's delete follows its parent's. The order forces
/// a third pass, of the chunk documents alone, reading their heads only:
/// holding the deletes from the chunk pass instead would hold a block per
/// deleted chunk document.
async fn write_chunk_deletes(
    snapshot: &Snapshot,
    scope: &Scope,
    writer: &mut ArchiveWriter,
    output: &Output,
    chain: Option<&Chain>,
) -> Result<(), Stop> {
    let ids: RapidHashSet<Cid> = scope
        .collections
        .iter()
        .filter(|collection| collection.chunk)
        .map(|collection| collection.id)
        .collect();
    let mut view = chain.map(|chain| ChainView::new(chain, ids));
    let mut docs = Docs::new(snapshot.systemstore.clone(), scope, chunks);
    while let Some(doc) = docs.next().await? {
        output.gone()?;
        if let Some(view) = view.as_mut() {
            while view.purged_before(&doc.doc_id).await?.is_some() {}
        }
        let heads_now = heads(&snapshot.headstore, doc.short_id).await?;
        let parent = match view.as_mut() {
            Some(view) => view.doc(&doc.doc_id).await?,
            None => None,
        };
        if let Some(view) = view.as_mut() {
            view.advance_doc(&doc.doc_id);
        }
        if parent
            .as_ref()
            .is_some_and(|parent| chain::same_heads(&parent.heads, &heads_now))
        {
            // Unchanged: the chain holds its delete, as it holds its blocks.
            workers::yield_now().await;
            continue;
        }
        let carried = match &parent {
            Some(parent) => match diff::carried(&snapshot.blocks, &heads_now, &parent.heads).await?
            {
                Some(carried) => Some(carried),
                None => return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into()),
            },
            None => None,
        };
        for head in heads_now {
            let Some(bytes) = snapshot.blocks.block(&head).await? else {
                return Err(BackupError::MissingBlock(head).into());
            };
            let block =
                Block::from_dag_cbor(&bytes).map_err(|_| BackupError::UndecodableBlock(head))?;
            let deletes = matches!(
                &block.delta,
                CrdtDelta::Composite(delta) if delta.status == DocumentStatus::Deleted as u8
            );
            if !deletes {
                continue;
            }
            if carried
                .as_ref()
                .is_some_and(|carried| !carried.contains(&head))
            {
                continue;
            }
            if let Some(signature) = &block.signature {
                write_block(&snapshot.blocks, writer, output, signature).await?;
            }
            output.push(writer.block(&head, &bytes)?).await?;
        }
        workers::yield_now().await;
    }
    Ok(())
}

/// Every `@branchable` collection's record and history, each history's
/// segments from the oldest up, and before each collection block what it is
/// the first to record: the purged history it links and its encryption
/// block.
async fn write_collections(
    snapshot: &Snapshot,
    scope: &Scope,
    plans: Vec<CollectionPlan>,
    writer: &mut ArchiveWriter,
    output: &Output,
) -> Result<(), Stop> {
    for plan in plans {
        output.gone()?;
        // An incremental whose parent names the same heads writes the entry and
        // none of its blocks: its history is inherited from the chain, and an
        // import finds the collection named for its relationships
        // (`defra.backup.car.incremental.contents`).
        let record = Record::Coll(CollRecord::new(plan.id, plan.heads.clone()));
        output.push(writer.record(&record)?).await?;
        match plan.history {
            CollectionHistory::Segmented(checkpoints) => {
                let carried = match &plan.parent_heads {
                    Some(parent) => match diff::carried(&snapshot.blocks, &plan.heads, parent)
                        .await?
                    {
                        Some(carried) => Some(carried),
                        None => {
                            return Err(BackupError::PrunedHistory(vec![plan.name.clone()]).into())
                        }
                    },
                    None => None,
                };
                // A block the chain holds is not written again, and the walk
                // stops at one: an incremental holds none its parent does
                // (`defra.backup.car.incremental.contents`).
                let mut purged = PurgedHistory::new(
                    &snapshot.blocks,
                    &snapshot.systemstore,
                    scope,
                    carried.as_ref(),
                );
                for index in (0..checkpoints.len()).rev() {
                    let blocks =
                        dag::segment(&snapshot.blocks, &checkpoints, index, carried.as_ref())
                            .await?;
                    for block in blocks {
                        for (cid, bytes) in purged.before(&block.recorded, output, None).await? {
                            output.push(writer.block(&cid, &bytes)?).await?;
                        }
                        if let Some(signature) = &block.signature {
                            write_block(&snapshot.blocks, writer, output, signature).await?;
                        }
                        output.push(writer.block(&block.cid, &block.bytes)?).await?;
                    }
                }
            }
            CollectionHistory::Unordered => {
                let carried = match &plan.parent_heads {
                    Some(parent) => match diff::carried(&snapshot.blocks, &plan.heads, parent)
                        .await?
                    {
                        Some(carried) => Some(carried),
                        None => {
                            return Err(BackupError::PrunedHistory(vec![plan.name.clone()]).into())
                        }
                    },
                    None => None,
                };
                let mut purged = PurgedHistory::new(
                    &snapshot.blocks,
                    &snapshot.systemstore,
                    scope,
                    carried.as_ref(),
                );
                let order = dag::collection_links_first(
                    &snapshot.blocks,
                    &plan.heads,
                    carried.as_ref(),
                    output,
                    None,
                )
                .await?;
                for cid in order {
                    let recorded = dag::recorded(&snapshot.blocks, &cid).await?;
                    for (cid, bytes) in purged.before(&recorded, output, None).await? {
                        output.push(writer.block(&cid, &bytes)?).await?;
                    }
                    write_block(&snapshot.blocks, writer, output, &cid).await?;
                }
            }
        }
    }
    Ok(())
}

/// The policy and resource pairs of the covered collections with a document
/// policy, each once, in order.
fn covered_resources(scope: &Scope) -> Vec<(&str, &str)> {
    let mut resources: Vec<(&str, &str)> = scope
        .collections
        .iter()
        .filter_map(|collection| collection.policy.as_ref())
        .filter(|policy| policy.id != acp::NODE_POLICY_ID)
        .map(|policy| (policy.id.as_str(), policy.resource_name.as_str()))
        .collect();
    resources.sort_unstable();
    resources.dedup();
    resources
}

/// The records that a covered object with no owner awaits its owner, each
/// written as an `awaited` state record naming the backup whose unfinished
/// import holds it, with a document's genesis
/// (`defra.backup.car.format.state`); one on an object with an owner locks
/// nothing and is not written. With no `writer`, writes nothing and reads
/// them all, so a record the export cannot write refuses it before its first
/// byte: whether the file holds any, which its header's major says.
async fn write_awaited(
    snapshot: &Snapshot,
    scope: &Scope,
    mut writer: Option<(&mut ArchiveWriter, &Output)>,
) -> Result<bool, Stop> {
    let store =
        acp::zanzibar::store::TransactionZanzibarStore::new_unvalidated(snapshot.acpstore.clone());
    let mut written = 0usize;
    for (policy, resource) in covered_resources(scope) {
        let prefix = acp::zanzibar::store::TransactionZanzibarStore::awaited_resource_prefix(
            policy, resource,
        );
        let start = prefix.len();
        let mut pages = Pages::new(snapshot.acpstore.clone(), prefix.into_bytes()).keys_only();
        while let Some(pair) = pages.next().await? {
            // `<object>/<holder>`: an object ID holds no `/`.
            let rest = &pair.key[start..];
            let Some(end) = rest.iter().position(|byte| *byte == b'/') else {
                continue;
            };
            let (object, holder) = (&rest[..end], &rest[end + 1..]);
            if !covers(snapshot, scope, policy, resource, object).await? {
                continue;
            }
            // `covers` read it as text.
            let object = String::from_utf8_lossy(object).into_owned();
            let owned = !zanzibar::store::ZanzibarStore::get_relation_subjects(
                &store,
                policy,
                resource,
                &object,
                acp::OWNER_RELATION,
            )
            .await
            .map_err(|error| BackupError::Corrupt(error.to_string()))?
            .is_empty();
            if owned {
                continue;
            }
            let holder = Cid::try_from(holder).map_err(|error| {
                BackupError::Corrupt(format!(
                    "the awaited-owner record of {object} names a holder that is not a backup header: {error}"
                ))
            })?;
            let genesis = match Cid::try_from(object.as_str()) {
                Ok(_) => None,
                Err(_) => match genesis_of(snapshot, &object).await? {
                    Some(genesis) => Some(genesis),
                    // No history left: the file holds no entry for it.
                    None => continue,
                },
            };
            written += 1;
            if let Some((writer, output)) = writer.as_mut() {
                let record = Record::State(StateRecord::Awaited(car::record::AwaitedState::new(
                    policy.to_owned(),
                    resource.to_owned(),
                    object,
                    genesis,
                    holder,
                )));
                output.push(writer.record(&record)?).await?;
                if written.is_multiple_of(RELATIONSHIP_SLICE) {
                    output.gone()?;
                }
            }
            if written.is_multiple_of(RELATIONSHIP_SLICE) {
                workers::yield_now().await;
            }
        }
    }
    Ok(written > 0)
}

/// Blocks a genesis walk reads between yields.
const GENESIS_SLICE: usize = 256;

/// The genesis composite of the covered document `doc_id`, walked from its
/// heads, or `None` when it has none left.
async fn genesis_of(snapshot: &Snapshot, doc_id: &str) -> crate::Result<Option<Cid>> {
    let Some(doc_ref) = crate::docid::map::peek_doc_ref(&snapshot.systemstore, doc_id).await?
    else {
        return Ok(None);
    };
    let heads = heads(&snapshot.headstore, doc_ref.doc_short_id).await?;
    if heads.is_empty() {
        return Ok(None);
    }
    // The genesis is the oldest composite: following each composite's own
    // heads from the document's reaches it. A field's head is read once and
    // not followed, and no encryption block is read.
    let mut stack = heads;
    let mut seen = RapidHashSet::default();
    let mut genesis: Option<Cid> = None;
    while let Some(cid) = stack.pop() {
        if !seen.insert(cid) {
            continue;
        }
        if seen.len().is_multiple_of(GENESIS_SLICE) {
            workers::yield_now().await;
        }
        let Some(bytes) = snapshot.blocks.block(&cid).await? else {
            return Err(BackupError::PrunedHistory(vec![doc_id.to_owned()]).into());
        };
        let block = Block::from_dag_cbor(&bytes).map_err(|error| {
            BackupError::Corrupt(format!("block {cid} of document {doc_id}: {error}"))
        })?;
        if !matches!(block.delta, CrdtDelta::Composite(_)) {
            continue;
        }
        let parents = block.heads.unwrap_or_default();
        if parents.is_empty() && genesis.is_none_or(|first| cid < first) {
            genesis = Some(cid);
        }
        stack.extend(parents);
    }
    Ok(genesis)
}

/// The relationships of every covered document whose collection has a
/// policy, and of every covered `@branchable` collection with one (its
/// creator's registration, whose object is the collection ID): each policy
/// resource's relationships read in pages, in object order, an object's kept
/// when the export covers it under that resource.
async fn write_relationships(
    snapshot: &Snapshot,
    scope: &Scope,
    writer: &mut ArchiveWriter,
    output: &Output,
) -> Result<(), Stop> {
    let mut written = 0usize;
    for (policy, resource) in covered_resources(scope) {
        let prefix = format!("/zanzibar/{policy}/rel/{resource}/");
        let start = prefix.len();
        let mut pages = Pages::new(snapshot.acpstore.clone(), prefix.into_bytes());
        // The object the last relationship named, and whether it is covered.
        let mut last: Option<(Vec<u8>, bool)> = None;
        while let Some(pair) = pages.next().await? {
            let rest = &pair.key[start..];
            let Some(end) = rest.iter().position(|byte| *byte == b'/') else {
                continue;
            };
            let object = &rest[..end];
            let covered = match &last {
                Some((named, covered)) if named.as_slice() == object => *covered,
                _ => {
                    let covered = covers(snapshot, scope, policy, resource, object).await?;
                    last = Some((object.to_vec(), covered));
                    covered
                }
            };
            if !covered {
                continue;
            }
            let relationship: zanzibar::types::Relationship = serde_json::from_slice(&pair.value)
                .map_err(|error| {
                BackupError::Corrupt(format!("a stored relationship does not decode: {error}"))
            })?;
            let record = Record::State(StateRecord::Relationship(
                car::record::RelationshipState::new(
                    policy.to_owned(),
                    relationship.resource,
                    relationship.object_id,
                    relationship.relation,
                    relationship.subject.to_string(),
                ),
            ));
            output.push(writer.record(&record)?).await?;
            written += 1;
            if written.is_multiple_of(RELATIONSHIP_SLICE) {
                output.gone()?;
                workers::yield_now().await;
            }
        }
    }
    Ok(())
}

/// Whether the export covers the ACP object `object` under `policy`'s
/// `resource`: a covered `@branchable` collection with that policy, named by
/// its collection ID, or a document by its own DocID (not an alias) in a
/// covered collection with that policy.
async fn covers(
    snapshot: &Snapshot,
    scope: &Scope,
    policy: &str,
    resource: &str,
    object: &[u8],
) -> crate::Result<bool> {
    let Ok(object) = std::str::from_utf8(object) else {
        return Ok(false);
    };
    let bound = |collection: &super::scope::Covered| {
        collection
            .policy
            .as_ref()
            .is_some_and(|binding| binding.id == policy && binding.resource_name == resource)
    };
    if let Ok(collection_id) = Cid::try_from(object) {
        return Ok(scope.collections.iter().any(|collection| {
            collection.branchable && collection.id == collection_id && bound(collection)
        }));
    }
    let Some(doc_ref) = crate::docid::map::peek_doc_ref(&snapshot.systemstore, object).await?
    else {
        return Ok(false);
    };
    if !scope
        .by_short_id(doc_ref.collection_short_id)
        .is_some_and(bound)
    {
        return Ok(false);
    }
    let own = crate::docid::map::get_doc_id(&snapshot.systemstore, doc_ref.doc_short_id).await?;
    Ok(own.as_deref() == Some(object))
}

async fn write_block(
    blocks: &Blocks,
    writer: &mut ArchiveWriter,
    output: &Output,
    cid: &Cid,
) -> Result<(), Stop> {
    let Some(bytes) = blocks.any(cid).await? else {
        return Err(BackupError::MissingBlock(*cid).into());
    };
    output.push(writer.block(cid, &bytes)?).await?;
    Ok(())
}

/// The time now, in milliseconds since the Unix epoch.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_millis() as u64)
        .unwrap_or_default()
}
