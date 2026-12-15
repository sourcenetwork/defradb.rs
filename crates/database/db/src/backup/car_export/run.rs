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
//! to check it is whole, and once, holding its bytes, to write it. A pass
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
use identity::Did;
use rapidhash::RapidHashSet;
use storage::corekv::Store;

use super::blocks::Blocks;
use super::dag::{CollectionHistory, PurgedHistory};
use super::docs::{chunks, every, heads, others, Docs};
use super::document::{walk, Keep, Walk};
use super::pages::Pages;
use super::scope::{resolve, Scope};
use super::state::{lenses, policies, versions, Lens};
use super::stream::{Output, Stop};
use super::{dag, ExportOptions};
use crate::access::nac::{acting_did, authorized};
use crate::backup::BackupError;
use crate::backup::{ExportGate, ExportStep};
use crate::txn::DbTxn;
use crate::{DevelopmentOperation, DB};

/// How many relationships are written between yields.
const RELATIONSHIP_SLICE: usize = 64;

/// Runs the export `options` asks for, as the identity acting in `context`,
/// writing the file to `output`.
pub(super) async fn run<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    options: &ExportOptions,
    output: Output,
) where
    S: Store,
{
    if let Err(Stop::Failed(error)) = export(context, database, options, &output).await {
        output.fail(error);
    }
    if let Some(gate) = &database.options().backup_export_gate {
        gate.ended();
    }
}

async fn export<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    options: &ExportOptions,
    output: &Output,
) -> Result<(), Stop>
where
    S: Store,
{
    let txn = database.new_txn(true).await?;
    let written = export_in(context, database, options, output, &txn).await;
    let _ = txn.discard();
    written
}

async fn export_in<S>(
    context: &RequestContext,
    database: &Arc<DB<S>>,
    options: &ExportOptions,
    output: &Output,
    txn: &DbTxn<S>,
) -> Result<(), Stop>
where
    S: Store,
{
    authorize(context, database, txn).await?;
    let snapshot = Snapshot::of(txn)?;
    let scope = resolve(txn, &snapshot.systemstore, &options.collections).await?;
    write(database, options, output, &snapshot, &scope).await
}

/// With node access control enabled, the `backup-export` permission; else
/// development mode (`defra.backup.car.access`). Status and decision come
/// from one load of node access control in `txn`, the export's snapshot.
async fn authorize<S>(
    context: &RequestContext,
    database: &DB<S>,
    txn: &DbTxn<S>,
) -> crate::Result<()>
where
    S: Store,
{
    let development = || database.require_development(DevelopmentOperation::BackupExport);
    let Some(nac) = database.nac_manager() else {
        return development();
    };
    if !nac.binds_transactions() {
        // Decided outside the snapshot, as remote ACP answers are
        // (`defra.acp.remote_relationship_prepared`).
        return match nac.is_enabled().await {
            true => {
                database
                    .check_node_access_as(context, NodePermission::BackupExport)
                    .await
            }
            false => development(),
        };
    }
    let identity = acting_did(context);
    let node = identity.is_some() && identity == database.node_did();
    let acting = identity.unwrap_or_else(Did::wildcard);
    let decided = nac
        .decide_bound_in_txn(
            txn.acpstore()?,
            &acting,
            &NodePermission::BackupExport.go_order(),
            true,
        )
        .await?;
    match decided {
        // The node's own identity holds every permission.
        Some(_) if node => Ok(()),
        Some(decided) => authorized(decided),
        None => development(),
    }
}

/// The stores of the export's one snapshot.
struct Snapshot {
    blocks: Blocks,
    headstore: NamespaceView,
    systemstore: NamespaceView,
    acpstore: NamespaceView,
}

impl Snapshot {
    fn of<S>(txn: &DbTxn<S>) -> crate::Result<Self>
    where
        S: Store,
    {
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
    heads: Vec<Cid>,
    history: CollectionHistory,
}

async fn write<S>(
    database: &DB<S>,
    options: &ExportOptions,
    output: &Output,
    snapshot: &Snapshot,
    scope: &Scope,
) -> Result<(), Stop>
where
    S: Store,
{
    let gate = database.options().backup_export_gate.as_deref();
    let prepared = prepare(snapshot, scope, options, output, gate).await?;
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
    check_documents(snapshot, scope, options.include_keys, output, gate).await?;
    output.ready();

    let mut writer = ArchiveWriter::new(WriterOptions::default())?;
    let header = HeaderRecord::new(
        BackupKind::Full,
        now_ms(),
        options.collections.clone(),
        database.peer_id().to_owned(),
        Vec::new(),
    );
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
    write_documents(snapshot, scope, &mut writer, output, Part::Chunks).await?;
    write_documents(snapshot, scope, &mut writer, output, Part::Others).await?;
    write_chunk_deletes(snapshot, scope, &mut writer, output).await?;
    write_collections(snapshot, scope, prepared.collections, &mut writer, output).await?;
    write_relationships(snapshot, scope, &mut writer, output).await?;
    let finish = writer.finish()?;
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
    let mut purged = PurgedHistory::new(&snapshot.blocks, &snapshot.systemstore, scope);
    for collection in scope.collections.iter().filter(|c| c.branchable) {
        let heads =
            crate::block::heads::live_collection_heads(&snapshot.headstore, collection.short_id)
                .await?
                .live;
        let history =
            dag::plan_collection(&snapshot.blocks, &heads, &mut purged, output, gate).await?;
        collections.push(CollectionPlan {
            id: collection.id,
            heads,
            history,
        });
    }
    if purged.keys && !options.include_keys {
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
async fn check_documents(
    snapshot: &Snapshot,
    scope: &Scope,
    include_keys: bool,
    output: &Output,
    gate: Option<&dyn ExportGate>,
) -> Result<(), Stop> {
    let mut pruned = Vec::new();
    let mut missing_keys = Vec::new();
    let mut keys = false;
    let mut docs = Docs::new(snapshot.systemstore.clone(), scope, every);
    while let Some(doc) = docs.next().await? {
        if let Some(gate) = gate {
            gate.enter(ExportStep::Document, Box::pin(output.gone_wait()))
                .await;
        }
        output.gone()?;
        let heads = heads(&snapshot.headstore, doc.short_id).await?;
        if heads.is_empty() {
            continue;
        }
        match walk(&snapshot.blocks, &heads, Keep::Keys).await? {
            Walk::Pruned => pruned.push(doc.doc_id),
            Walk::MissingKeys => missing_keys.push(doc.doc_id),
            Walk::Whole(history) => keys |= history.has_keys(),
        }
        workers::yield_now().await;
    }
    if !pruned.is_empty() {
        return Err(BackupError::PrunedHistory(pruned).into());
    }
    if !missing_keys.is_empty() {
        return Err(BackupError::MissingKeys(missing_keys).into());
    }
    if keys && !include_keys {
        return Err(BackupError::PlaintextKeys.into());
    }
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
) -> Result<(), Stop> {
    let wants = match part {
        Part::Chunks => chunks,
        Part::Others => others,
    };
    let mut docs = Docs::new(snapshot.systemstore.clone(), scope, wants);
    while let Some(doc) = docs.next().await? {
        output.gone()?;
        let heads = heads(&snapshot.headstore, doc.short_id).await?;
        if heads.is_empty() {
            continue;
        }
        let history = match walk(&snapshot.blocks, &heads, Keep::Bytes).await? {
            Walk::Whole(history) => history,
            Walk::Pruned => return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into()),
            Walk::MissingKeys => return Err(BackupError::MissingKeys(vec![doc.doc_id]).into()),
        };
        let Some(genesis) = history.genesis else {
            return Err(BackupError::PrunedHistory(vec![doc.doc_id]).into());
        };
        let record = Record::Doc(DocRecord::new(genesis, doc.collection.id, heads.clone()));
        output.push(writer.record(&record)?).await?;
        for (cid, bytes) in &history.encryptions {
            let Some(bytes) = bytes else {
                return Err(BackupError::MissingBlock(*cid).into());
            };
            output.push(writer.block(cid, bytes)?).await?;
        }
        let held_back = match part {
            Part::Chunks => history.deletes(&heads),
            Part::Others => RapidHashSet::default(),
        };
        for cid in history.order(&heads) {
            if held_back.contains(&cid) {
                continue;
            }
            let Some(bytes) = history.bytes(&cid) else {
                return Err(BackupError::MissingBlock(cid).into());
            };
            output.push(writer.block(&cid, bytes)?).await?;
        }
        workers::yield_now().await;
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
) -> Result<(), Stop> {
    let mut docs = Docs::new(snapshot.systemstore.clone(), scope, chunks);
    while let Some(doc) = docs.next().await? {
        output.gone()?;
        for head in heads(&snapshot.headstore, doc.short_id).await? {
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
    let mut purged = PurgedHistory::new(&snapshot.blocks, &snapshot.systemstore, scope);
    for plan in plans {
        output.gone()?;
        let record = Record::Coll(CollRecord::new(plan.id, plan.heads.clone()));
        output.push(writer.record(&record)?).await?;
        match plan.history {
            CollectionHistory::Segmented(checkpoints) => {
                for index in (0..checkpoints.len()).rev() {
                    for block in dag::segment(&snapshot.blocks, &checkpoints, index).await? {
                        for (cid, bytes) in purged.before(&block.recorded).await? {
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
                let order =
                    dag::collection_links_first(&snapshot.blocks, &plan.heads, output, None)
                        .await?;
                for cid in order {
                    let recorded = dag::recorded(&snapshot.blocks, &cid).await?;
                    for (cid, bytes) in purged.before(&recorded).await? {
                        output.push(writer.block(&cid, &bytes)?).await?;
                    }
                    write_block(&snapshot.blocks, writer, output, &cid).await?;
                }
            }
        }
    }
    Ok(())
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
    let mut resources: Vec<(&str, &str)> = scope
        .collections
        .iter()
        .filter_map(|collection| collection.policy.as_ref())
        .filter(|policy| policy.id != acp::NODE_POLICY_ID)
        .map(|policy| (policy.id.as_str(), policy.resource_name.as_str()))
        .collect();
    resources.sort_unstable();
    resources.dedup();
    let mut written = 0usize;
    for (policy, resource) in resources {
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
