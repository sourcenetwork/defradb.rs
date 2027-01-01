//! Blob values a write takes from a document its writer may read.
//! Model: `proofs/tla/BlobClaim.tla`.
//!
//! The query layer decides whom the writer may read, before the write. The
//! write's transaction asks again, so a revocation or a purge in between wins.

use acp::Identity;
use datastore::NamespaceView;
use defra_core::{ListRoot, RequestContext};
use document::Document;
use pieces::ValueId;
use query::error::QueryError;
use query::fetcher::{BlobHolder, BlobHolders, BlobSource};
use query::prepared::PreparedInputMemo;
use rapidhash::RapidHashSet;
use storage::corekv::{IterOptions, Iterator as _};
use storage::keys::doc_id_index::BlockCIDToDocIDKey;
use storage::keys::{PieceOwnerKey, PieceUseKey};
use storage::namespace::Namespace;

use crate::collection::Collection;
use crate::database::DB;
use crate::docid::map::{get_doc_ids_for_block, get_doc_ref, set_pieces_held, value_lists};
use crate::error::{Error, Result};

/// How many documents one request to the query layer names.
const PAGE: usize = 64;

/// A document the writer may read, and how it stores the value.
pub(super) struct Source {
    pub(super) doc_id: String,
    pub(super) stored: BlobSource,
}

struct Holder {
    collection_id: String,
    source: Source,
}

fn not_held(id: ValueId) -> QueryError {
    QueryError::BlobNotHeld {
        hash: id.to_cid().to_string(),
    }
}

fn failed(error: Error) -> QueryError {
    crate::error::storage_query_error(error, "find a stored blob")
}

/// A document that holds `id` and that the writer may read. A hash nobody
/// stores and one the writer may not read are refused in the same words.
pub(super) async fn find(
    db: &DB,
    id: ValueId,
    context: &RequestContext,
    inputs: Option<&PreparedInputMemo>,
) -> query::error::Result<Source> {
    let Some(inputs) = inputs else {
        return Err(not_held(id));
    };
    let txn = db.new_txn(true).await.map_err(failed)?;
    let holders = match (txn.systemstore(), txn.datastore()) {
        (Ok(systemstore), Ok(datastore)) => {
            holders(db, &systemstore, &datastore, &id.to_cid().to_string()).await
        }
        (Err(error), _) | (_, Err(error)) => Err(error),
    };
    let discarded = txn.discard();
    let mut holders = holders.map_err(failed)?;
    discarded.map_err(failed)?;

    let mut start = 0;
    while start < holders.len() {
        let end = holders.len().min(start + PAGE);
        let request = BlobHolders {
            identity: context.identity().map(str::to_owned),
            dac_bypass: context.dac_bypass(),
            holders: holders[start..end]
                .iter()
                .map(|holder| BlobHolder {
                    collection_id: holder.collection_id.clone(),
                    doc_id: holder.source.doc_id.clone(),
                })
                .collect(),
        }
        .request();
        let Some(answer) = inputs.get(&request) else {
            return Err(QueryError::NeedsInput(request));
        };
        if let Some(place) = BlobHolders::readable(&answer)? {
            if start + place < end {
                return Ok(holders.swap_remove(start + place).source);
            }
        }
        start = end;
    }
    Err(not_held(id))
}

/// Every live document that holds the value `hash` names.
async fn holders(
    db: &DB,
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    hash: &str,
) -> Result<Vec<Holder>> {
    let blockstore = systemstore.sibling(Namespace::Blockstore);
    let mut seen = RapidHashSet::default();
    let mut holders = Vec::new();
    for stored in value_lists(systemstore, hash).await? {
        let root = stored.root().to_cid();
        let name = root.to_string();
        let mut doc_ids = Vec::new();
        for block in names_under(systemstore, PieceUseKey::blocks_naming(&name)).await? {
            if is_stored(&blockstore, &block).await? {
                doc_ids.extend(get_doc_ids_for_block(systemstore, &block).await?);
            }
        }
        for doc_id in names_under(systemstore, PieceOwnerKey::prefix_for(&name)).await? {
            let holds = db.document_holds(systemstore, datastore, &doc_id, &root);
            if holds.await? == Some(true) {
                doc_ids.push(doc_id);
            }
        }
        for doc_id in doc_ids {
            if !seen.insert(doc_id.clone()) {
                continue;
            }
            if let Some(collection) = live(db, systemstore, datastore, &doc_id).await? {
                holders.push(Holder {
                    collection_id: collection.collection_id().to_owned(),
                    source: Source { doc_id, stored },
                });
            }
        }
    }
    Ok(holders)
}

/// The collection of `doc_id`, unless the document is deleted or purged.
async fn live(
    db: &DB,
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    doc_id: &str,
) -> Result<Option<Collection>> {
    let Some(doc) = get_doc_ref(systemstore, doc_id).await? else {
        return Ok(None);
    };
    let Some(collection) = db.find_collection_by_root_id(doc.collection_short_id) else {
        return Ok(None);
    };
    let deleted = collection.is_deleted(datastore, doc.doc_short_id).await?;
    Ok((!deleted).then_some(collection))
}

/// Refuses the write when a document it takes a value from no longer names the
/// value or may no longer be read. The reads are the write's own, so a change
/// that commits first makes the write run again.
///
/// `written` limits this to the fields the write changed: a document written
/// before still remembers what that write took.
pub(crate) async fn confirm(
    db: &DB,
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    doc: &Document,
    written: Option<&RapidHashSet<String>>,
    context: &RequestContext,
) -> query::error::Result<()> {
    for claim in doc.claims() {
        if written.is_some_and(|fields| !fields.contains(&claim.field)) {
            continue;
        }
        let Some(collection) = live(db, systemstore, datastore, &claim.doc_id)
            .await
            .map_err(failed)?
        else {
            return Err(not_held(claim.value));
        };
        let named = names(db, systemstore, datastore, &claim.doc_id, claim.root)
            .await
            .map_err(failed)?;
        if !named || !may_read(db, systemstore, &collection, &claim.doc_id, context).await? {
            return Err(not_held(claim.value));
        }
    }
    Ok(())
}

/// Whether a kept version of `doc_id`, or its value now, names the list.
async fn names(
    db: &DB,
    systemstore: &NamespaceView,
    datastore: &NamespaceView,
    doc_id: &str,
    root: ListRoot,
) -> Result<bool> {
    let blockstore = systemstore.sibling(Namespace::Blockstore);
    let root = root.to_cid();
    let name = root.to_string();
    for block in names_under(systemstore, PieceUseKey::blocks_naming(&name)).await? {
        let owned = BlockCIDToDocIDKey::bytes_for(&block, doc_id);
        if systemstore.get(&owned).await?.is_some() && is_stored(&blockstore, &block).await? {
            return Ok(true);
        }
    }
    let holds = db.document_holds(systemstore, datastore, doc_id, &root);
    Ok(holds.await? == Some(true))
}

/// Whether the writer may read `doc_id`, as this transaction sees it. A remote
/// provider cannot join it: its answer from before the write stands.
async fn may_read(
    db: &DB,
    systemstore: &NamespaceView,
    collection: &Collection,
    doc_id: &str,
    context: &RequestContext,
) -> query::error::Result<bool> {
    let acpstore = systemstore.sibling(Namespace::Acpstore);
    let read = acp::nac::NodePermission::DocumentRead;
    let node = db
        .check_collection_access_in_txn(context, acpstore.clone(), collection.collection_id(), read)
        .await;
    match node {
        Ok(()) => {}
        Err(Error::NotAuthorized { .. }) => return Ok(false),
        Err(error) => return Err(failed(error)),
    }
    let schema = collection.schema();
    let (Some(policy), Some(provider)) = (schema.policy.as_ref(), db.document_acp()) else {
        return Ok(true);
    };
    let Some(scoped) = provider.bind_transaction(acpstore) else {
        return Ok(true);
    };
    query::txn::check_doc_read_access_as(
        context,
        &*scoped,
        None,
        &Identity::from(crate::access::nac::acting_did(context)),
        &policy.id,
        &policy.resource_name,
        &schema.collection_id,
        schema.is_branchable,
        doc_id,
        None,
    )
    .await
}

/// Records the pieces the node holds of a value it has only in part, so a read
/// of `doc_id` fetches the others and no more.
pub(crate) async fn record_held(
    systemstore: &NamespaceView,
    doc: &Document,
    written: Option<&RapidHashSet<String>>,
    doc_id: &str,
) -> query::error::Result<()> {
    for claim in doc.claims() {
        if written.is_some_and(|fields| !fields.contains(&claim.field)) {
            continue;
        }
        if let Some(held) = &claim.held {
            set_pieces_held(systemstore, &claim.root, doc_id, held)
                .await
                .map_err(failed)?;
        }
    }
    Ok(())
}

async fn is_stored(blockstore: &NamespaceView, block: &str) -> Result<bool> {
    let Ok(block) = cid::Cid::try_from(block) else {
        return Ok(false);
    };
    Ok(blockstore.has(&block.to_bytes()).await?)
}

/// The rest of every key under `prefix`. Not validated: the records found are
/// read again one by one, and a new one refuses nobody.
async fn names_under(systemstore: &NamespaceView, prefix: Vec<u8>) -> Result<Vec<String>> {
    let skip = prefix.len();
    let options = IterOptions::new().with_prefix(prefix).with_keys_only(true);
    let mut iter = systemstore.iterator(options).await?;
    let mut names = Vec::new();
    while let Some(pair) = iter.next().await? {
        if let Ok(name) = std::str::from_utf8(&pair.key[skip..]) {
            names.push(name.to_owned());
        }
    }
    iter.close().await?;
    Ok(names)
}
