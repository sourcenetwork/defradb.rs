//! Automatic stamping: a node configured as a local authority
//! (`DbOptions::auto_finalize`) stamps every document it holds finalize on
//! whenever it receives blocks for one. The merge that stores a block with
//! data notes the document as owed a stamp; the stamp is written later, in a
//! transaction of its own, as an explicit finalize is: an empty block by the
//! node on the document's heads, pinning the log's heads. A document whose
//! create is tentative has no stamps, and one the node does not finalize is
//! left alone. An empty block received is never stamped again, so two
//! authorities do not stamp each other's stamps.
//!
//! The stamp's signature is made outside the transaction that writes it: the
//! plan reads each document's heads and the log's heads from a snapshot,
//! builds the stamp and signs it with the node's key. The transaction writes
//! the stamp only when it reads the same heads, so it finds a signature for
//! the exact bytes; otherwise the document stays owed and the next plan signs
//! the stamp on the heads it reads then.

use std::sync::Arc;

use datastore::{BasicTxn, NamespaceView};
use defra_core::block::Block;
use defra_core::thread_bounds::MaybeBoxFuture;
use defra_core::RequestContext;
use query::prepared::PreparedInputMemo;
use storage::corekv::{AppendLog, Store};

use super::error::{DocumentError, Result};
use super::release::Release;
use super::settle::{settle, Incoming};
use crate::access::relationships::{current, pinning_heads, Stores};
use crate::access::signed::{signature_request, Signer};
use crate::block::builder::{
    composite_on, write_composite_block, BlockAccess, BuildError, DocHeadsSnapshot,
};
use crate::collection::loader::load_collection_from_systemstore;
use crate::database::DB;
use crate::owed::{
    drain_all, first_page, owe, Asks, Drive, Driven, Kind, Page, Planned, Requests, Target, Worked,
};

pub const KIND: &str = "auto_stamp";

fn target(collection_short_id: u32) -> Target {
    Target {
        kind: KIND,
        collection_short_id,
        id: 0,
    }
}

/// `/acpjlog/stamp/<collShortID>/`: documents owed a stamp.
fn log(collection_short_id: u32) -> AppendLog {
    let base = format!("/acpjlog/stamp/{collection_short_id}/");
    AppendLog::new(
        format!("{base}head").into_bytes(),
        format!("{base}row/").into_bytes(),
    )
}

/// Whether a block is worth a stamp: it carries data, or deletes.
pub(crate) fn wants_stamp(block: &Block) -> bool {
    super::record::carries_data(block)
}

/// Note, in the transaction of `systemstore`, that the document
/// `doc_short_id` of the collection `collection_short_id` is owed a stamp.
pub(crate) async fn owe_stamp(
    systemstore: &NamespaceView,
    collection_short_id: u32,
    doc_short_id: u64,
    requests: &Requests,
) -> Result<()> {
    let datastore = systemstore.sibling(storage::namespace::Namespace::Datastore);
    let asks = Asks::new(requests.clone(), [target(collection_short_id)]);
    owe(
        &datastore,
        &log(collection_short_id),
        target(collection_short_id),
        doc_short_id,
        Some(&asks),
    )
    .await
    .map_err(|e| DocumentError::from(crate::Error::from(e)))
}

pub(crate) fn kind<S>() -> Box<dyn Drive<S>>
where
    S: Store + 'static,
{
    Box::new(Driven(Arc::new(AutoStamp)))
}

pub(crate) struct AutoStamp;

pub(crate) struct Plan {
    name: String,
    short_id: u32,
    positions: Vec<u64>,
    docs: Vec<u64>,
    /// The node's own context, signing with its key.
    context: RequestContext,
    author: String,
    requests: Requests,
    /// Where a stamp that releases what waits on a document reports it.
    release: Option<Release>,
    /// The signatures of the stamps on the heads the plan read.
    signatures: PreparedInputMemo,
    /// Where a stamp is published once it commits, as a local write is.
    publish: super::announce::Publish,
}

impl<S> Kind<S> for AutoStamp
where
    S: Store + 'static,
{
    type Plan = Plan;
    type Error = DocumentError;

    fn name(&self) -> &'static str {
        KIND
    }

    fn targets(&self, db: &DB<S>) -> Result<Vec<(String, Target)>> {
        if !db.options().auto_finalize {
            return Ok(Vec::new());
        }
        let mut targets = Vec::new();
        for name in db.list_collections()? {
            let Some(collection) = db.get_collection(&name)? else {
                continue;
            };
            if db.judged_policy(&collection).is_some() {
                targets.push((name, target(collection.resolved_root_id())));
            }
        }
        Ok(targets)
    }

    async fn plan(
        &self,
        db: &DB<S>,
        label: &str,
        target: Target,
        page: &Page,
    ) -> Result<Planned<Plan, DocumentError>> {
        let Some(collection) = db.get_collection(label)? else {
            return Ok(Planned::Nothing);
        };
        let Some(node) = db.node_did() else {
            return Ok(Planned::Nothing);
        };
        let context = db
            .policy_context(
                &collection,
                &RequestContext::default().with_identity(Some(node.to_string())),
            )
            .map_err(|e| crate::Error::Other(e.to_string()))?;
        let author =
            DB::<S>::written_by(&context).map_err(|e| crate::Error::Other(e.to_string()))?;
        let snapshot = db.new_txn(true).await?;
        let planned = async {
            let entries = first_page(
                &snapshot.datastore()?,
                &log(target.collection_short_id),
                page.size.entries(),
            )
            .await
            .map_err(|e| crate::Error::Other(e.to_string()))?;
            let mut docs: Vec<u64> = entries.iter().map(|(_, doc)| *doc).collect();
            docs.sort_unstable();
            docs.dedup();
            docs.retain(|doc| !page.skip.contains(doc));
            let signatures = sign_stamps(&snapshot, &collection, &context, &docs).await?;
            Ok::<_, DocumentError>((entries, docs, signatures))
        }
        .await;
        let _ = snapshot.discard();
        let (entries, docs, signatures) = planned?;
        if entries.is_empty() {
            return Ok(Planned::Nothing);
        }
        let mut positions: Vec<u64> = entries.iter().map(|(at, _)| *at).collect();
        positions.sort_unstable();
        Ok(Planned::Apply(Plan {
            name: label.to_owned(),
            short_id: target.collection_short_id,
            positions,
            docs,
            context,
            author,
            requests: db.owed.requests.clone(),
            release: db.local_commit_release().cloned(),
            signatures,
            publish: super::announce::Publish::of(db),
        }))
    }

    fn apply<'t>(
        &'t self,
        txn: &'t mut BasicTxn,
        plan: &'t Plan,
    ) -> MaybeBoxFuture<'t, Result<Worked<DocumentError>>> {
        Box::pin(async move { apply(txn, plan).await })
    }

    fn failed(&self, _label: &str, _target: Target, source: DocumentError) -> DocumentError {
        source
    }
}

async fn apply(txn: &mut BasicTxn, plan: &Plan) -> Result<Worked<DocumentError>> {
    let datastore = txn.datastore();
    let systemstore = txn.systemstore();
    let blockstore = txn.blockstore();
    let headstore = txn.headstore();
    let mut worked = Worked::default();
    let mut carry = Vec::new();
    let collection = load_collection_from_systemstore(&systemstore, &plan.name).await?;
    let policy = collection
        .as_ref()
        .and_then(|collection| collection.schema().policy.clone());
    if let (Some(collection), Some(policy)) = (collection, policy) {
        let stores = Stores::of(&systemstore);
        let cached = current(&stores, &policy.id).await?;
        for &doc in &plan.docs {
            let Some(doc_id) = crate::docid::map::get_doc_id(&systemstore, doc).await? else {
                worked.moved.push(doc);
                continue;
            };
            let object = doc_id.clone();
            let finalizes = cached.state.create_final(&object)
                && cached
                    .state
                    .holds_permission(&object, &plan.author, relationship_log::FINALIZE)
                    .unwrap_or(false);
            if !finalizes {
                worked.moved.push(doc);
                continue;
            }
            let parents = DocHeadsSnapshot::load(&headstore, doc)
                .await
                .map_err(|e| crate::Error::Other(e.to_string()))?
                .field_heads("C");
            let attested = plan.context.attested().is_some();
            let heads = pinning_heads(&stores, &policy.id, attested, &parents).await?;
            let access = BlockAccess {
                pin: Some(heads.iter().map(ToString::to_string).collect()),
                attested: plan.context.attested().map(str::to_owned),
            };
            let written = write_composite_block(
                &blockstore,
                &headstore,
                &doc_id,
                doc,
                collection.version_id(),
                plan.context.signing(),
                None,
                Some(&plan.signatures),
                None,
                &access,
                1,
            )
            .await;
            let written = match written {
                Ok(written) => written,
                // The heads moved since the plan signed: owed again.
                Err(BuildError::NeedsInput(_)) => {
                    carry.push(doc);
                    continue;
                }
                Err(e) => return Err(crate::Error::Other(e.to_string()).into()),
            };
            worked.moved.push(doc);
            crate::docid::map::set_block_doc_id_mapping(
                &systemstore,
                &written.cid.to_string(),
                &doc_id,
            )
            .await?;
            let block = Block::from_dag_cbor(&written.block)
                .map_err(|e| crate::Error::Other(e.to_string()))?;
            settle(
                &systemstore,
                Incoming {
                    policy_id: &policy.id,
                    collection: &collection,
                    doc_id: &doc_id,
                    doc_short_id: doc,
                    cid: written.cid,
                    block: &block,
                    author: plan.author.clone(),
                    local: true,
                    merged: false,
                    se_key: None,
                },
                Some(&plan.requests),
                plan.release.as_ref(),
            )
            .await?;
            super::announce::stamp_on_commit(
                &plan.publish,
                |callback| txn.on_commit_shared(callback).map_err(crate::Error::from),
                &collection,
                &doc_id,
                written.cid,
                &written.block,
                plan.context.creator().map(str::to_owned),
            )?;
        }
    } else {
        worked.moved.extend(plan.docs.iter().copied());
    }
    let log = log(plan.short_id);
    worked.carried = !carry.is_empty();
    for doc in carry {
        datastore
            .append(&log, &doc.to_be_bytes(), None)
            .await
            .map_err(crate::Error::from)?;
    }
    let mut runs: Vec<std::ops::RangeInclusive<u64>> = Vec::new();
    for &position in &plan.positions {
        match runs.last_mut() {
            Some(run) if *run.end() + 1 == position => *run = *run.start()..=position,
            _ => runs.push(position..=position),
        }
    }
    for run in runs {
        datastore
            .truncate_log(&log, run)
            .await
            .map_err(crate::Error::from)?;
    }
    worked.progressed = true;
    Ok(worked)
}

/// The signatures, by the key `context` signs with, of the stamps on `docs`
/// of `collection` as `snapshot` reads their heads and the log's: made here,
/// outside the transaction that writes them.
async fn sign_stamps<S>(
    snapshot: &crate::txn::DbTxn<S>,
    collection: &crate::collection::Collection,
    context: &RequestContext,
    docs: &[u64],
) -> Result<PreparedInputMemo>
where
    S: Store,
{
    let signatures = PreparedInputMemo::default();
    let (Some(policy), Some(signer)) = (
        collection.schema().policy.as_ref(),
        context.signing().cloned().and_then(Signer::from_config),
    ) else {
        return Ok(signatures);
    };
    let systemstore = snapshot.systemstore()?;
    let headstore = snapshot.headstore()?;
    let stores = Stores::of(&systemstore);
    let failed = |e: String| DocumentError::from(crate::Error::Other(e));
    for &doc in docs {
        let held = DocHeadsSnapshot::load(&headstore, doc)
            .await
            .map_err(|e| failed(e.to_string()))?;
        let attested = context.attested().is_some();
        let heads = pinning_heads(&stores, &policy.id, attested, &held.field_heads("C")).await?;
        let access = BlockAccess {
            pin: Some(heads.iter().map(ToString::to_string).collect()),
            attested: context.attested().map(str::to_owned),
        };
        let stamp = composite_on(&held, collection.version_id(), &access, 1);
        let bytes = stamp.to_dag_cbor().map_err(|e| failed(e.to_string()))?;
        let request =
            signature_request(&signer, bytes.clone()).map_err(|e| failed(e.to_string()))?;
        let value = signer
            .sign_value(&bytes)
            .map_err(|e| failed(e.to_string()))?;
        signatures.insert(request, value);
    }
    Ok(signatures)
}

impl<S> DB<S>
where
    S: Store + 'static,
{
    /// Write every stamp owed, until nothing is owed but what fails.
    pub async fn drain_auto_stamps(&self) -> Result<()> {
        drain_all(self, Arc::new(AutoStamp)).await
    }
}
