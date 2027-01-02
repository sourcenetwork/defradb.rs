use std::sync::Arc;

use async_trait::async_trait;
use cid::Cid;
use defra_core::block::{Block, CrdtDelta, IMMUTABLE_LINK_NAME};
use defra_core::thread_bounds::MaybeSendSync;
use document::{DocID, Document, NormalValue};
use kovan_map::HopscotchMap;
use rapidhash::fast::RandomState;
use regolith::sync::OnceCell;
use storage::corekv::IterOptions;
use storage::index::SimpleIndex;
use storage::keys::doc_id_index::decode_doc_short_id;

use crate::collection::Collection;
use crate::merge::merge_handler::DbMergeHandler;
use crate::txn::DbTxn;

/// A field a composite links to, as its field block carries it.
#[derive(Debug, Clone, PartialEq)]
pub enum FieldValue {
    Value(NormalValue),
    /// The field block is encrypted; its value is not a verdict input.
    Encrypted,
    /// This node does not hold the field block.
    NotHeld(Cid),
    /// The field block is held but its value does not decode.
    Undecodable,
}

/// The reads a [`super::MergeValidator`] may base a verdict on.
///
/// Every read is addressed by content, or scoped to one snapshot taken for the
/// verdict. `Ok(None)` means the input is not held: a validator defers on it,
/// naming the CID it waited for.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait MergeView: MaybeSendSync {
    async fn block(&self, cid: &Cid) -> crate::Result<Option<Block>>;

    /// The fields a composite links to, by field name.
    async fn composite_fields(&self, cid: &Cid)
        -> crate::Result<Option<Vec<(String, FieldValue)>>>;

    /// The entries [`Self::composite_fields`] returns for `names`, in the
    /// composite's order. Backends may decode only the named fields.
    async fn composite_fields_named(
        &self,
        cid: &Cid,
        names: &[&str],
    ) -> crate::Result<Option<Vec<(String, FieldValue)>>> {
        Ok(self.composite_fields(cid).await?.map(|fields| {
            fields
                .into_iter()
                .filter(|(name, _)| names.contains(&name.as_str()))
                .collect()
        }))
    }

    /// The genesis composite reached by following first heads from `cid`.
    /// `None` when an ancestor on the way is not held.
    async fn genesis(&self, cid: &Cid) -> crate::Result<Option<Cid>>;

    /// Document IDs in `collection` whose merged `field` equals `value`, read
    /// from one snapshot shared by every call during this verdict.
    ///
    /// Only an `@immutable` scalar LWW field may be looked up; any other field
    /// is an `Err`. An immutable field is set once, so a document that matches
    /// on one replica matches on every replica holding it, whatever order its
    /// updates merged in. A mutable field could match on one replica and not
    /// another. Documents still arrive over time, so an empty result must
    /// defer, never reject.
    ///
    /// Deleted documents are included: a delete merges on one replica before
    /// another, and an immutable field does not change by being deleted, so
    /// presence here depends only on whether the document has replicated. The
    /// ids come back sorted by id string, so two replicas holding the same
    /// documents return the same `Vec`.
    async fn find_documents(
        &self,
        collection: &str,
        field: &str,
        value: &NormalValue,
    ) -> crate::Result<Vec<String>>;

    /// The `@immutable` scalar LWW fields of the merged document `doc_id` in
    /// `collection`, read from the same snapshot as [`Self::find_documents`].
    /// Mutable fields are never returned: only a field set once reads the same
    /// on every replica that holds the document, whatever order its updates
    /// merged in.
    ///
    /// Absence is not stable, so it must defer, never reject: `None` means the
    /// document is not merged here yet, and an immutable field missing from
    /// the list may still be set by an update not yet merged. A deleted
    /// document is still returned: deletion is a merge like any other, and a
    /// read that changed with it would give two replicas different verdicts.
    async fn immutable_fields(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<Option<Vec<(String, NormalValue)>>>;
}

/// By (collection, field); `None` when the field has no index a lookup can use.
type ChosenIndexes = HopscotchMap<(String, String), Option<Arc<SimpleIndex>>, RandomState>;

/// One verdict's reads. Every read of the verdict sees one snapshot, opened on
/// first use; what the verdict derives from that snapshot (the index chosen
/// per field, the deleted documents per collection) is kept for its other
/// reads. A validator may issue reads concurrently, so the snapshot is a
/// `OnceCell` and the memos are lock-free maps: two reads that race to fill
/// the same entry compute the same value from the same snapshot.
pub(crate) struct DbMergeView<'a> {
    /// The merge handler this view belongs to; `None` for a view that only
    /// reads the store and loads no block.
    handler: Option<&'a DbMergeHandler>,
    db: &'a Arc<crate::database::DB>,
    snapshot: OnceCell<DbTxn>,
    /// The index chosen for each (collection, field) looked up this verdict.
    pub(super) indexes: ChosenIndexes,
    /// The deleted documents of each collection scanned this verdict, by
    /// collection name: the snapshot is fixed, so one scan serves every
    /// lookup the verdict makes.
    deleted: HopscotchMap<String, Arc<Vec<Document>>, RandomState>,
}

impl<'a> DbMergeView<'a> {
    pub(crate) fn new(handler: &'a DbMergeHandler) -> Self {
        Self::over(&handler.db, Some(handler))
    }

    /// A view over `db` alone: its reads come from the store, and a read that
    /// needs a block answers an error rather than loading one.
    pub(crate) fn over_db(db: &'a Arc<crate::database::DB>) -> Self {
        Self::over(db, None)
    }

    fn over(db: &'a Arc<crate::database::DB>, handler: Option<&'a DbMergeHandler>) -> Self {
        Self {
            handler,
            db,
            snapshot: OnceCell::new(),
            indexes: HopscotchMap::with_hasher(RandomState::default()),
            deleted: HopscotchMap::with_hasher(RandomState::default()),
        }
    }

    pub(crate) async fn finish(self) {
        if let Some(txn) = self.snapshot.into_inner() {
            let _ = txn.discard();
        }
    }

    async fn load(&self, cid: &Cid) -> Result<Option<Block>, String> {
        let Some(handler) = self.handler else {
            return Err("this view reads the store only and loads no block".to_string());
        };
        match handler.cached_block_bytes(cid).await {
            Ok(Some(data)) => Block::from_dag_cbor(&data)
                .map(Some)
                .map_err(|error| error.to_string()),
            Ok(None) => Ok(None),
            Err(error) => Err(error.to_string()),
        }
    }

    async fn composite_fields_matching(
        &self,
        cid: &Cid,
        names: Option<&[&str]>,
    ) -> crate::Result<Option<Vec<(String, FieldValue)>>> {
        let Some(composite) = self.load(cid).await? else {
            return Ok(None);
        };
        let mut fields = Vec::new();
        for link in composite.links.iter().flatten() {
            let inspect = if link.name == IMMUTABLE_LINK_NAME {
                names.is_none_or(|names| !names.is_empty())
            } else {
                names.is_none_or(|names| names.contains(&link.name.as_str()))
            };
            if !inspect {
                continue;
            }
            let report_link = names.is_none_or(|names| names.contains(&link.name.as_str()));
            let value = match self.load(&link.link).await? {
                None => FieldValue::NotHeld(link.link),
                Some(field) if field.encryption.is_some() => FieldValue::Encrypted,
                // An Immutable block stands for its fields, each reported by name.
                Some(Block {
                    delta: CrdtDelta::Immutable(payload),
                    ..
                }) => {
                    fields.extend(
                        payload
                            .fields
                            .iter()
                            .filter(|(name, _)| {
                                names.is_none_or(|names| names.contains(&name.as_str()))
                            })
                            .map(|(name, data)| (name.clone(), decode(data))),
                    );
                    continue;
                }
                Some(field) => field
                    .delta
                    .field()
                    .map_or(FieldValue::Undecodable, |delta| decode(delta.data)),
            };
            if report_link {
                fields.push((link.name.clone(), value));
            }
        }
        Ok(Some(fields))
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl MergeView for DbMergeView<'_> {
    async fn block(&self, cid: &Cid) -> crate::Result<Option<Block>> {
        Ok(self.load(cid).await?)
    }

    async fn composite_fields(
        &self,
        cid: &Cid,
    ) -> crate::Result<Option<Vec<(String, FieldValue)>>> {
        self.composite_fields_matching(cid, None).await
    }

    async fn composite_fields_named(
        &self,
        cid: &Cid,
        names: &[&str],
    ) -> crate::Result<Option<Vec<(String, FieldValue)>>> {
        self.composite_fields_matching(cid, Some(names)).await
    }

    async fn genesis(&self, cid: &Cid) -> crate::Result<Option<Cid>> {
        let mut current = *cid;
        for depth in 0.. {
            let Some(handler) = self.handler else {
                return Err(crate::Error::Other(
                    "this view reads the store only and loads no block".to_string(),
                ));
            };
            handler
                .ensure_merge_depth_merge(&current, depth)
                .map_err(|error| error.to_string())?;
            let Some(block) = self.load(&current).await? else {
                return Ok(None);
            };
            match block.heads.as_deref().and_then(<[Cid]>::first) {
                Some(parent) => current = *parent,
                None => return Ok(Some(current)),
            }
        }
        unreachable!("the depth check ends the walk")
    }

    async fn find_documents(
        &self,
        collection: &str,
        field: &str,
        value: &NormalValue,
    ) -> crate::Result<Vec<String>> {
        let Some(collection) = self.collection(collection)? else {
            return Ok(Vec::new());
        };
        if !super::is_immutable_scalar_field(collection.schema(), field) {
            return Err(crate::Error::Other(format ! ("find_documents field '{field}' in collection '{}' must be an @immutable scalar LWW field" , collection . name ())));
        }
        let documents = match self.indexed_documents(&collection, field, value).await? {
            Some(documents) => documents,
            None => self.documents(&collection).await?,
        };
        let mut ids: Vec<String> = documents
            .into_iter()
            .filter(|document| document.get(field) == Some(value))
            .filter_map(|document| document.id().map(|id| id.to_string()))
            .collect();
        // Both paths yield node-local short-id order; the id string is the
        // same on every replica.
        ids.sort();
        ids.dedup();
        Ok(ids)
    }

    async fn immutable_fields(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> crate::Result<Option<Vec<(String, NormalValue)>>> {
        let Some((collection, document)) = self.document(collection, doc_id).await? else {
            return Ok(None);
        };
        let schema = collection.schema();
        let mut fields: Vec<(String, NormalValue)> = document
            .field_names()
            .filter(|name| super::is_immutable_scalar_field(schema, name))
            .filter_map(|name| {
                document
                    .get(name)
                    .map(|value| (name.to_string(), value.clone()))
            })
            .collect();
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Some(fields))
    }
}

impl DbMergeView<'_> {
    /// The verdict's snapshot, opened on first use. A read that arrives while
    /// another opens it waits for that one rather than opening a second.
    pub(super) async fn snapshot(&self) -> Result<&DbTxn, String> {
        self.snapshot
            .get_or_try_init(async {
                self.db
                    .new_txn(true)
                    .await
                    .map_err(|error| error.to_string())
            })
            .await
    }

    /// The merged fields of `doc_id` in `collection`, deleted or not: those
    /// `names` picks, or every field when `names` is empty. `None` when the
    /// collection or the document is unknown here.
    pub(crate) async fn document_fields(
        &self,
        collection: &str,
        doc_id: &str,
        names: &[&str],
    ) -> Result<Option<Vec<(String, FieldValue)>>, String> {
        let Some((_, document)) = self.document(collection, doc_id).await? else {
            return Ok(None);
        };
        let mut fields: Vec<(String, FieldValue)> = document
            .field_names()
            .filter(|name| names.is_empty() || names.contains(name))
            .filter_map(|name| {
                document
                    .get(name)
                    .map(|value| (name.to_string(), FieldValue::Value(value.clone())))
            })
            .collect();
        fields.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(Some(fields))
    }

    fn collection(&self, name: &str) -> Result<Option<Collection>, String> {
        self.db
            .get_collection(name)
            .map_err(|error| error.to_string())
    }

    /// The merged document `doc_id` of `collection`, read by id, deleted or
    /// not. `None` when the collection or the document is unknown.
    async fn document(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> Result<Option<(Collection, Document)>, String> {
        let Some(collection) = self.collection(collection)? else {
            return Ok(None);
        };
        let Ok(parsed) = doc_id.parse::<DocID>() else {
            return Ok(None);
        };
        let txn = self.snapshot().await?;
        let datastore = txn.datastore().map_err(|error| error.to_string())?;
        let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
        let Some((short_id, canonical)) = collection
            .resolve_doc_identity(&systemstore, &parsed)
            .await
            .map_err(|error| error.to_string())?
        else {
            return Ok(None);
        };
        // An alias resolves to its document; only the canonical id names it here.
        if canonical.to_string() != doc_id {
            return Ok(None);
        }
        let document = collection
            .get_with_datastore_include_deleted(&datastore, short_id, &canonical, false)
            .await
            .map_err(|error| error.to_string())?
            .map(|(document, _)| document);
        Ok(document.map(|document| (collection, document)))
    }

    /// The canonical id of `doc_id` in `collection`, on this view's snapshot.
    /// `None` when the collection or the id is unknown here.
    pub(crate) async fn canonical_doc_id(
        &self,
        collection: &str,
        doc_id: &str,
    ) -> Result<Option<String>, String> {
        let Some(collection) = self.collection(collection)? else {
            return Ok(None);
        };
        let Ok(parsed) = doc_id.parse::<DocID>() else {
            return Ok(None);
        };
        let txn = self.snapshot().await?;
        let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
        let resolved = collection
            .resolve_doc_identity(&systemstore, &parsed)
            .await
            .map_err(|error| error.to_string())?;
        Ok(resolved.map(|(_, canonical)| canonical.to_string()))
    }

    /// Every merged document of `collection` on this verdict's snapshot,
    /// deleted or not.
    async fn documents(&self, collection: &Collection) -> Result<Vec<Document>, String> {
        let txn = self.snapshot().await?;
        let datastore = txn.datastore().map_err(|error| error.to_string())?;
        let systemstore = txn.systemstore().map_err(|error| error.to_string())?;
        Ok(collection
            .get_all_with_datastore_include_deleted(&datastore, &systemstore, true)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(document, _)| document)
            .collect())
    }

    /// The deleted documents of `collection` on this verdict's snapshot: a
    /// scan of the deletion markers, whose cost follows the deleted rows and
    /// not the collection. An index drops a document's entries when it is
    /// deleted, so a lookup through an index has to add these back. Deletion
    /// markers are never removed, so the scan is done once per collection
    /// per verdict, however many lookups the verdict makes.
    pub(super) async fn deleted_documents(
        &self,
        collection: &Collection,
    ) -> Result<Arc<Vec<Document>>, String> {
        if let Some(cached) = self.deleted.get(collection.name()) {
            return Ok(cached);
        }
        let documents = Arc::new(self.scan_deleted_documents(collection).await?);
        Ok(self
            .deleted
            .get_or_insert(collection.name().to_string(), documents))
    }

    async fn scan_deleted_documents(
        &self,
        collection: &Collection,
    ) -> Result<Vec<Document>, String> {
        let txn = self.snapshot().await?;
        let datastore = txn.datastore().map_err(|error| error.to_string())?;
        let systemstore = txn.systemstore().map_err(|error| error.to_string())?;

        let mut prefix = storage::keys::document::DELETED_KEY_PREFIX.to_vec();
        prefix.extend_from_slice(collection.collection_id().as_bytes());
        prefix.push(b'/');
        let prefix_len = prefix.len();
        let mut markers = datastore
            .iterator(IterOptions::new().with_prefix(prefix))
            .await
            .map_err(|error| error.to_string())?;
        let mut short_ids = Vec::new();
        while let Some(pair) = markers.next().await.map_err(|error| error.to_string())? {
            if let Ok(short_id) = decode_doc_short_id(&pair.key[prefix_len..]) {
                short_ids.push(short_id);
            }
        }
        markers.close().await.map_err(|error| error.to_string())?;
        if short_ids.is_empty() {
            return Ok(Vec::new());
        }
        Ok(collection
            .get_by_short_ids(&datastore, &systemstore, &short_ids, true)
            .await
            .map_err(|error| error.to_string())?
            .into_iter()
            .map(|(_, document, _)| document)
            .collect())
    }
}

fn decode(mut data: &[u8]) -> FieldValue {
    ciborium::from_reader::<NormalValue, _>(&mut data)
        .map(FieldValue::Value)
        .unwrap_or(FieldValue::Undecodable)
}
