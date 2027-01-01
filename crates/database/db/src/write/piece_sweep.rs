//! Removes the pieces and lists no stored version names.
//! Model: `proofs/tla/PieceSweep.tla`.
//!
//! Pages are listed from a snapshot, and each removal is decided again in a
//! transaction of its own, so a sweep may stop anywhere and holds nobody up.

use std::sync::Arc;

use cid::Cid;
use crdt::stored::StoredParts;
use datastore::NamespaceView;
use defra_core::{BlobValue, RequestContext};
use rapidhash::RapidHashMap;
use storage::corekv::{IterOptions, Iterator as _, Store as _};
use storage::keys::{PieceOwnerKey, PieceUseKey};
use storage::namespace::Namespace;
use storage::stores::piece_keys::{list_key, piece_key, piece_part_key, seal_key};
use storage::stores::piece_layout::parts_of;

use crate::database::DB;
use crate::docid::map::get_doc_ref;
use crate::error::{Error, Result};
use crate::txn::DbTxn;
use crate::write::blob_claim::upload_source;

/// How many keys one listing snapshot names.
const PAGE: usize = 256;

/// What a sweep removed.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct SweptPieces {
    /// Pieces and lists.
    pub removed: u64,
    /// The bytes they held in the store.
    pub freed: u64,
}

impl SweptPieces {
    fn add(&mut self, bytes: Option<u64>) {
        if let Some(bytes) = bytes {
            self.removed += 1;
            self.freed += bytes;
        }
    }
}

/// Records a sweep tidies once what they speak of is gone.
#[derive(Clone, Copy)]
enum Record {
    /// `/blob/part/<root>/<doc>/<piece>`: its list is gone.
    Fetched,
    /// `/blob/in/<piece>/<root>`: its list is gone, and nobody is storing it.
    InList,
    /// `/blob/hold/<target>/<writer>`: its writer stopped.
    Hold,
    /// `/blob/upload/<hash>/<uploader>`: the list it names is gone.
    Upload,
    /// `/blob/value/<hash>/<root>`: its list is gone.
    Value,
}

impl Record {
    fn prefix(self) -> &'static str {
        match self {
            Self::Fetched => "/blob/part/",
            Self::InList => "/blob/in/",
            Self::Hold => "/blob/hold/",
            Self::Upload => "/blob/upload/",
            Self::Value => "/blob/value/",
        }
    }
}

impl DB {
    /// Removes every piece and list no stored version names and no running
    /// write uses. Checked against the node permission of a collection truncate.
    pub async fn sweep_pieces_as(
        self: &Arc<Self>,
        context: &RequestContext,
    ) -> Result<SweptPieces> {
        if context.txn().is_some() {
            return Err(Error::PieceSweepInTransaction);
        }
        // The truncate permission alone: a sweep opens no collection.
        self.check_node_permissions_as(context, &[acp::nac::NodePermission::CollectionTruncate])
            .await?;
        self.sweep_pieces().await
    }

    /// Sweeps at the configured interval until the task is stopped; `None`
    /// when none is configured.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn start_piece_sweeps(self: Arc<Self>) -> Option<crate::Background> {
        let every = self.blob_sweep_interval()?;
        let pool = self.pool().cloned();
        let sweeps =
            workers::spawn_background(pool.as_ref(), "db::piece_sweep", move || async move {
                let Err(error) = workers::every(every, || async {
                    if let Err(error) = self.sweep_pieces().await {
                        tracing::warn!(%error, "a sweep of unused Blob pieces failed");
                    }
                })
                .await;
                tracing::error!(%error, "unused Blob pieces are not swept: no timer could be set");
            });
        Some(sweeps.into())
    }

    async fn sweep_pieces(self: &Arc<Self>) -> Result<SweptPieces> {
        self.blob_uploads().sweep();
        let mut swept = SweptPieces::default();
        let mut after = None;
        while let Some(page) = self.keys_after(list_key(&[]), &mut after).await? {
            for root in page.iter().filter_map(|key| cid_of(&key[1..])) {
                swept.add(self.sweep_list(root).await?);
            }
        }
        self.tidy(Record::Fetched).await?;
        // After the lists: a piece is unused once no list counts it.
        self.tidy(Record::InList).await?;
        let mut after = None;
        while let Some(page) = self.keys_after(piece_key(&[]), &mut after).await? {
            // A part's key names no piece: it goes with its piece.
            for piece in page.iter().filter_map(|key| cid_of(&key[1..])) {
                if self.piece_looks_unused(&piece).await? {
                    swept.add(self.sweep_piece(piece).await?);
                }
            }
        }
        self.tidy(Record::Hold).await?;
        self.tidy(Record::Upload).await?;
        self.tidy(Record::Value).await?;
        if swept.removed > 0 {
            tracing::info!(swept.removed, swept.freed, "Swept unused Blob pieces");
        }
        Ok(swept)
    }

    /// The next page of raw keys that start with `prefix`, `None` past the last.
    pub(crate) async fn keys_after(
        &self,
        prefix: Vec<u8>,
        after: &mut Option<Vec<u8>>,
    ) -> Result<Option<Vec<Vec<u8>>>> {
        let mut options = IterOptions::new().with_keys_only(true);
        if let Some(last) = after.take() {
            // The least key above `last`.
            options = options.with_start([last, vec![0]].concat());
        }
        let txn = self.store().new_txn(true).await?;
        let mut keys = Vec::with_capacity(PAGE);
        {
            let mut iter = txn.iterator(options.with_prefix(prefix)).await?;
            while keys.len() < PAGE {
                let Some(pair) = iter.next().await? else {
                    break;
                };
                keys.push(pair.key.to_vec());
            }
            iter.close().await?;
        }
        txn.discard();
        *after = keys.last().cloned();
        Ok((!keys.is_empty()).then_some(keys))
    }

    async fn sweep_list(self: &Arc<Self>, root: Cid) -> Result<Option<u64>> {
        // A commit may land without a wait, and other tasks share this worker.
        workers::yield_now().await;
        // A key added later is a running writer's, and that writer holds the list.
        let mut after = None;
        let seals = self
            .keys_after(seal_prefix(&root), &mut after)
            .await?
            .unwrap_or_default();
        let db = Arc::clone(self);
        self.transact_db(move |txn| {
            let (db, seals) = (Arc::clone(&db), seals.clone());
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let raw = txn.datastore()?.root();
                let key = list_key(&root.to_bytes());
                let Some(stored) = raw.get(&key).await? else {
                    return Ok(None);
                };
                if db.list_is_used(txn, &root).await? {
                    return Ok(None);
                }
                raw.delete(&key).await?;
                for seal in &seals {
                    raw.delete(seal).await?;
                }
                let name = root.to_string();
                for prefix in [
                    PieceUseKey::blocks_naming(&name),
                    PieceUseKey::holds_of(&name),
                    PieceOwnerKey::prefix_for(&name),
                ] {
                    delete_under(&systemstore, prefix).await?;
                }
                Ok(Some(stored.len() as u64))
            })
        })
        .await
    }

    /// Whether a stored field block names the list, a document holds it now, or
    /// a running writer does.
    async fn list_is_used(&self, txn: &DbTxn, root: &Cid) -> Result<bool> {
        let systemstore = txn.systemstore()?;
        let blockstore = txn.blockstore()?;
        let name = root.to_string();
        for block in names_under(&systemstore, PieceUseKey::blocks_naming(&name)).await? {
            let Ok(block) = Cid::try_from(block.as_str()) else {
                continue;
            };
            if blockstore.has(&block.to_bytes()).await? {
                return Ok(true);
            }
        }
        for doc_id in names_under(&systemstore, PieceOwnerKey::prefix_for(&name)).await? {
            let holds = self
                .document_holds(&systemstore, &txn.datastore()?, &doc_id, root)
                .await?;
            // What cannot be read may hold the list: too long is better than lost.
            if holds.unwrap_or(true) {
                return Ok(true);
            }
        }
        self.is_held(&systemstore, &name).await
    }

    /// Whether the value `doc_id` stores now names the list. In a collection
    /// that keeps no history nothing else does. `None` when the document cannot
    /// be read.
    pub(crate) async fn document_holds(
        &self,
        systemstore: &NamespaceView,
        datastore: &NamespaceView,
        doc_id: &str,
        root: &Cid,
    ) -> Result<Option<bool>> {
        let Some(doc) = get_doc_ref(systemstore, doc_id).await? else {
            return Ok(Some(false));
        };
        let Some(collection) = self.find_collection_by_root_id(doc.collection_short_id) else {
            return Ok(None);
        };
        let key = collection.doc_key(doc.doc_short_id);
        let Some(stored) = datastore.get(&key).await? else {
            return Ok(Some(false));
        };
        let Some(stored) = StoredParts::decode(&stored) else {
            return Ok(None);
        };
        Ok(Some(stored.fields.values().any(|part| {
            BlobValue::from_cbor(part.value)
                .ok()
                .and_then(|value| value.pieces_root())
                .is_some_and(|held| held.to_cid() == *root)
        })))
    }

    /// Whether a running writer holds `target`. The writers are asked after the
    /// holds are read: one that starts in between would look stopped.
    async fn is_held(&self, systemstore: &NamespaceView, target: &str) -> Result<bool> {
        let holds = names_under(systemstore, PieceUseKey::holds_of(target)).await?;
        let writers = self.piece_store().writers();
        Ok(holds.iter().any(|writer| writers.runs(writer)))
    }

    async fn piece_is_used(&self, systemstore: &NamespaceView, piece: &Cid) -> Result<bool> {
        let name = piece.to_string();
        let lists = names_under(systemstore, PieceUseKey::lists_of(&name)).await?;
        Ok(!lists.is_empty() || self.is_held(systemstore, &name).await?)
    }

    /// Most pieces are used, and a snapshot is enough to pass over them.
    async fn piece_looks_unused(&self, piece: &Cid) -> Result<bool> {
        workers::yield_now().await;
        let txn = self.new_txn(true).await?;
        let used = self.piece_is_used(&txn.systemstore()?, piece).await;
        txn.discard()?;
        Ok(!used?)
    }

    async fn sweep_piece(self: &Arc<Self>, piece: Cid) -> Result<Option<u64>> {
        let db = Arc::clone(self);
        self.transact_db(move |txn| {
            let db = Arc::clone(&db);
            Box::pin(async move {
                let systemstore = txn.systemstore()?;
                let raw = txn.datastore()?.root();
                let cid = piece.to_bytes();
                let key = piece_key(&cid);
                let Some(stored) = raw.get(&key).await? else {
                    return Ok(None);
                };
                if db.piece_is_used(&systemstore, &piece).await? {
                    return Ok(None);
                }
                let mut bytes = stored.len() as u64;
                match parts_of(&stored) {
                    Ok(Some(header)) => {
                        bytes += header.len as u64;
                        for index in 0..header.count {
                            raw.delete(&piece_part_key(&cid, index)).await?;
                        }
                    }
                    Ok(None) => {}
                    Err(error) => {
                        tracing::warn!(%piece, %error, "an unused piece has a damaged header");
                    }
                }
                raw.delete(&key).await?;
                delete_under(&systemstore, PieceUseKey::holds_of(&piece.to_string())).await?;
                Ok(Some(bytes))
            })
        })
        .await
    }

    /// Deletes the records of `kind` that speak of something gone.
    async fn tidy(self: &Arc<Self>, kind: Record) -> Result<()> {
        let prefix = Namespace::Systemstore.prefix_key(kind.prefix().as_bytes());
        let skip = prefix.len() - kind.prefix().len();
        let mut after = None;
        while let Some(page) = self.keys_after(prefix.clone(), &mut after).await? {
            let keys: Vec<Vec<u8>> = page.iter().map(|key| key[skip..].to_vec()).collect();
            let txn = self.new_txn(true).await?;
            let stale = self.stale(&txn, kind, &keys).await;
            txn.discard()?;
            let stale = stale?;
            if stale.is_empty() {
                continue;
            }
            let db = Arc::clone(self);
            self.transact_db(move |txn| {
                let (db, keys) = (Arc::clone(&db), stale.clone());
                Box::pin(async move {
                    let systemstore = txn.systemstore()?;
                    for key in db.stale(txn, kind, &keys).await? {
                        systemstore.delete(&key).await?;
                    }
                    Ok(())
                })
            })
            .await?;
        }
        Ok(())
    }

    /// The ones of `keys`, records of `kind`, that speak of something gone.
    async fn stale(&self, txn: &DbTxn, kind: Record, keys: &[Vec<u8>]) -> Result<Vec<Vec<u8>>> {
        let systemstore = txn.systemstore()?;
        let raw = txn.datastore()?.root();
        let mut gone: RapidHashMap<Cid, bool> = RapidHashMap::default();
        let mut stale = Vec::new();
        for key in keys {
            let Ok(text) = std::str::from_utf8(&key[kind.prefix().len()..]) else {
                continue;
            };
            let (first, last) = text.split_once('/').unwrap_or((text, ""));
            let root = match kind {
                Record::Hold => {
                    if !self.piece_store().writers().runs(last) {
                        stale.push(key.clone());
                    }
                    continue;
                }
                Record::Fetched => Cid::try_from(first).ok(),
                Record::InList | Record::Value => Cid::try_from(last).ok(),
                Record::Upload => match systemstore.get(key).await? {
                    Some(record) => upload_source(&record).map(|upload| upload.root().to_cid()),
                    None => continue,
                },
            };
            let Some(root) = root else {
                continue;
            };
            let gone = match gone.get(&root) {
                Some(gone) => *gone,
                None => {
                    let absent = raw.get(&list_key(&root.to_bytes())).await?.is_none();
                    // Its writer records the pieces before it stores the list.
                    let is_gone = absent
                        && (!matches!(kind, Record::InList)
                            || !self.list_is_used(txn, &root).await?);
                    gone.insert(root, is_gone);
                    is_gone
                }
            };
            if gone {
                stale.push(key.clone());
            }
        }
        Ok(stale)
    }
}

/// The CID `bytes` are, and nothing after it.
pub(crate) fn cid_of(bytes: &[u8]) -> Option<Cid> {
    let mut rest = bytes;
    let cid = Cid::read_bytes(&mut rest).ok()?;
    rest.is_empty().then_some(cid)
}

/// The bytes every seal key of `root` starts with.
fn seal_prefix(root: &Cid) -> Vec<u8> {
    let mut key = seal_key(&root.to_bytes(), &[0; 32]);
    key.truncate(key.len() - 32);
    key
}

/// What follows `prefix` in each key under it, by a validated scan: a record
/// added before this transaction commits makes it decide again.
async fn names_under(systemstore: &NamespaceView, prefix: Vec<u8>) -> Result<Vec<String>> {
    let skip = prefix.len();
    let options = IterOptions::new()
        .with_prefix(prefix)
        .with_keys_only(true)
        .with_validation(true);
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

async fn delete_under(systemstore: &NamespaceView, prefix: Vec<u8>) -> Result<()> {
    for name in names_under(systemstore, prefix.clone()).await? {
        let key = [prefix.as_slice(), name.as_bytes()].concat();
        systemstore.delete(&key).await?;
    }
    Ok(())
}
