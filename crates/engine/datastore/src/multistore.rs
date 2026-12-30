/// Transaction-aware Multistore for the datastore layer.
///
/// Unlike the storage layer's Multistore which provides store-level access,
/// this provides namespaced access to a single underlying transaction.
/// This matches Go DefraDB's internal/datastore/multi.go pattern.
use async_trait::async_trait;
use bytes::Bytes;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::Arc;
use storage::corekv::{
    Error, IterOptions, Iterator, OnCommit, QueuedCallbacks, Reader, Result, Txn, Writer,
};
use storage::namespace::Namespace;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum GenesisReadAccess {
    AddressedBy(String),
    Public,
}

/// Owner metadata installed before namespace views are lent. Every view borrows
/// the same context; its owning layer interprets it and owns fallible operations.
pub trait OwnerContext: std::any::Any + storage::corekv::MaybeSendSync {}

impl<Context> OwnerContext for Context where Context: std::any::Any + storage::corekv::MaybeSendSync {}

pub trait ProjectionAcpInputs: storage::corekv::MaybeSendSync {
    fn get(&self, request: &[u8]) -> Option<Arc<[u8]>>;
    fn authority(&self, request: &[u8]) -> Option<Arc<dyn ProjectionAuthority>>;
}

pub trait ProjectionAuthority: storage::corekv::MaybeSendSync {
    fn as_any(&self) -> &dyn std::any::Any;
}

/// What a transaction owes once it has written node access control tuples
/// (a grant or a revocation in the node's policy, by any writer). The
/// database installs one per transaction; a transaction that writes no such
/// tuple never calls it, and pays nothing.
pub trait NodeAccessWrites: storage::corekv::MaybeSendSync {
    /// Called on each such write. Returns the commit work to register.
    fn written(&self) -> OnCommit;
}

/// One transaction shared by its namespace views.
///
/// Reads and writes take `&self` and go straight to the transaction, which
/// takes them that way: views share it with no lock. A callback registered
/// through a view waits in a queue, in order ([`QueuedCallbacks`]), until it
/// is settled into the transaction. A savepoint takes `&mut self` and turning
/// it back into the transaction takes `self`; only the holder of the one
/// remaining reference gets either ([`Arc::get_mut`], [`Arc::try_unwrap`]), so
/// a view still open at that moment is an error, never a wait. Each settles
/// the queue first, so a savepoint's discard takes back exactly what was
/// registered after it, and so does a drop, so a transaction that ends with
/// its last view still runs the abort callbacks registered through views.
pub struct SharedTxn {
    /// `None` only once [`into_txn`](Self::into_txn) has taken it.
    txn: Option<Box<dyn Txn>>,
    queued: QueuedCallbacks,
    /// The CRDT types of the node whose store the transaction runs on.
    crdts: storage::Crdts,
    owner_context: Option<Arc<dyn OwnerContext>>,
    node_access_writes: Option<Arc<dyn NodeAccessWrites>>,
    /// Whether the scans opened now validate their range at commit.
    scans_validated: AtomicBool,
    /// How many writes under [`CATALOG_PREFIXES`] and savepoint rollbacks
    /// the transaction has made, each counted once it has landed.
    ///
    /// [`CATALOG_PREFIXES`]: storage::keys::systemstore::CATALOG_PREFIXES
    catalog_writes: AtomicU64,
    /// Whether the transaction has advanced the committed schema version.
    /// Set by the first write to a key a collection view is read from, so a
    /// transaction that reads definitions and writes no catalog key never
    /// pays for the merge, and a rollback leaves it to advance again.
    schema_version_advanced: AtomicBool,
}

impl SharedTxn {
    fn txn(&self) -> Result<&dyn Txn> {
        self.txn.as_deref().ok_or(Error::DiscardedTxn)
    }

    fn txn_mut(&mut self) -> Result<&mut Box<dyn Txn>> {
        self.txn.as_mut().ok_or(Error::DiscardedTxn)
    }

    pub(crate) fn set_savepoint(&mut self) -> Result<()> {
        self.settle()?;
        self.txn_mut()?.set_savepoint()
    }

    pub(crate) fn rollback_to_savepoint(&mut self) -> Result<()> {
        self.settle()?;
        let rolled_back = self.txn_mut()?.rollback_to_savepoint();
        self.count_catalog_write();
        // The rollback drops the version merge a rolled-back catalog write
        // buffered, so a write after it must buffer one again.
        self.schema_version_advanced.store(false, Ordering::Release);
        rolled_back
    }

    pub(crate) fn release_savepoint(&mut self) -> Result<()> {
        self.settle()?;
        self.txn_mut()?.release_savepoint()
    }

    /// Hands the callbacks registered through views to the transaction, in
    /// order.
    fn settle(&mut self) -> Result<()> {
        let Some(txn) = self.txn.as_mut() else {
            return Ok(());
        };
        self.queued.settle_into(txn)
    }

    /// Where callbacks registered through a shared handle wait.
    pub(crate) fn queued(&self) -> &QueuedCallbacks {
        &self.queued
    }

    pub(crate) fn try_into_txn(shared: Arc<Self>) -> Result<Box<dyn Txn>> {
        let mut shared = Arc::try_unwrap(shared)
            .map_err(|_| Error::Other("transaction still has namespace references".into()))?;
        shared.settle()?;
        shared.txn.take().ok_or(Error::DiscardedTxn)
    }

    pub async fn merge(
        &self,
        namespace: Namespace,
        key: &[u8],
        operand: &[u8],
    ) -> crate::Result<()> {
        self.merge_engine(namespace, key, operand)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn merge_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
        operand: &[u8],
    ) -> Result<()> {
        let key = prefix_key(namespace, key);
        let merged = self.txn()?.merge_shared(&key, operand).await;
        self.note_write(&key, merged.is_ok()).await?;
        merged
    }

    pub async fn append(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> crate::Result<()> {
        self.append_engine(namespace, log, entry, once_key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn append_engine(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> Result<()> {
        let log = log.prefixed(&[namespace.prefix()]);
        let once_key = once_key.map(|key| prefix_key(namespace, key));
        self.txn()?
            .append_shared(&log, entry, once_key.as_deref())
            .await
    }

    pub async fn truncate_log(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> crate::Result<()> {
        self.truncate_log_engine(namespace, log, positions)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn truncate_log_engine(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> Result<()> {
        let log = log.prefixed(&[namespace.prefix()]);
        self.txn()?.truncate_log_shared(&log, positions).await
    }

    pub async fn appended(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
    ) -> crate::Result<Vec<Vec<u8>>> {
        self.appended_engine(namespace, log)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn appended_engine(
        &self,
        namespace: Namespace,
        log: &storage::corekv::AppendLog,
    ) -> Result<Vec<Vec<u8>>> {
        let log = log.prefixed(&[namespace.prefix()]);
        self.txn()?.appended(&log).await
    }

    /// Create a new shared transaction.
    // `Txn` drops its `Send + Sync` bounds on wasm32 (see `MaybeSendSync`), so
    // there the Arc wraps a non-Send value. That is sound in the
    // single-threaded browser runtime, and the return type has to stay `Arc`
    // for native callers that share it across threads.
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub fn new(txn: Box<dyn Txn>, crdts: storage::Crdts) -> Arc<Self> {
        Arc::new(Self {
            queued: QueuedCallbacks::new(txn.is_readonly()),
            txn: Some(txn),
            crdts,
            owner_context: None,
            node_access_writes: None,
            scans_validated: AtomicBool::new(false),
            catalog_writes: AtomicU64::new(0),
            schema_version_advanced: AtomicBool::new(false),
        })
    }

    pub(crate) fn set_owner_context(&mut self, context: Arc<dyn OwnerContext>) {
        self.owner_context = Some(context);
    }

    pub(crate) fn set_node_access_writes(&mut self, writes: Arc<dyn NodeAccessWrites>) {
        self.node_access_writes = Some(writes);
    }

    /// The CRDT types of the node whose store the transaction runs on.
    pub fn crdts(&self) -> &storage::Crdts {
        &self.crdts
    }

    /// Validate the range of every scan opened from now on, until turned
    /// off: for the reads a write decides on, so a concurrent change inside
    /// the scanned range aborts the decision at commit.
    pub fn set_scans_validated(&self, validated: bool) {
        self.scans_validated.store(validated, Ordering::Relaxed);
    }

    /// Whether scans opened from now validate their range at commit.
    pub fn scans_validated(&self) -> bool {
        self.scans_validated.load(Ordering::Relaxed)
    }

    /// How many writes this transaction has made to the keys a collection
    /// view is read from, savepoint rollbacks included: while it is
    /// unchanged, so is every such key the transaction reads.
    pub fn catalog_writes(&self) -> u64 {
        self.catalog_writes.load(Ordering::Acquire)
    }

    /// The committed schema version this transaction's snapshot sees: every
    /// catalog write committed at or before the snapshot is counted, and none
    /// after it. A transaction that has written a catalog key itself is
    /// excluded: its own buffered merge is not part of the snapshot, so the
    /// value here would name the view before its writes, not the one it
    /// answers.
    ///
    /// `None` for a transaction that has written a catalog key or cannot read
    /// in its snapshot; those materialize their own view.
    pub async fn schema_version(&self) -> crate::Result<Option<u64>> {
        if self.catalog_writes() > 0 {
            return Ok(None);
        }
        let key = prefix_key(
            Namespace::Systemstore,
            storage::keys::systemstore::SCHEMA_VERSION_KEY,
        );
        let stored = self.txn()?.get_parts(&key, &[]).await?;
        let version = storage::keys::systemstore::decode_schema_version(stored.as_deref())?;
        Ok(Some(version))
    }

    fn count_catalog_write(&self) {
        self.catalog_writes.fetch_add(1, Ordering::AcqRel);
    }

    /// Counts a write to `key`, a whole key with its namespace byte, once it
    /// has landed (`landed`), when a collection view is read from it, and
    /// advances the committed schema version in the same transaction.
    ///
    /// The version is advanced through this one place, and every writer of a
    /// view key writes through [`Self::set_engine`],
    /// [`Self::delete_engine`], [`Self::merge_engine`] or
    /// [`Self::root_set_engine`], so no writer can change a definition without
    /// advancing it. A transaction that writes the same key twice advances it
    /// once; a savepoint rollback clears the flag so a write after the
    /// rollback advances it again.
    ///
    /// A write that did not land changes nothing, so a failed write leaves
    /// both the count and the version where they were; the caller reports the
    /// write's own error.
    async fn note_write(&self, key: &[u8], landed: bool) -> Result<()> {
        let Some((&namespace, key)) = key.split_first() else {
            return Ok(());
        };
        if !landed
            || namespace != Namespace::Systemstore.prefix()
            || !storage::keys::systemstore::is_catalog_key(key)
        {
            return Ok(());
        }
        self.count_catalog_write();
        self.advance_schema_version().await
    }

    /// Advances the committed schema version once for this transaction. The
    /// first catalog write buffers the merge; the flag makes every later one
    /// free, and a rollback clears it so a write after the rollback advances
    /// again.
    ///
    /// A version that cannot be advanced is reported: a definition write that
    /// commits without it would leave every warm cache answering the previous
    /// definition, so the caller's write fails rather than landing silently
    /// ahead of the version that names it.
    async fn advance_schema_version(&self) -> Result<()> {
        if self.schema_version_advanced.swap(true, Ordering::AcqRel) {
            return Ok(());
        }
        let txn = self.txn()?;
        let key = prefix_key(
            Namespace::Systemstore,
            storage::keys::systemstore::SCHEMA_VERSION_KEY,
        );
        if let Err(error) = txn
            .merge_shared(&key, &storage::merge::counter_i64(1))
            .await
        {
            self.schema_version_advanced.store(false, Ordering::Release);
            return Err(error);
        }
        Ok(())
    }

    /// Get a value with namespace prefix.
    pub async fn get(&self, namespace: Namespace, key: &[u8]) -> crate::Result<Option<Bytes>> {
        self.get_engine(namespace, key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn get_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
    ) -> Result<Option<Bytes>> {
        self.txn()?.get(&prefix_key(namespace, key)).await
    }

    /// Read selected logical parts through the shared engine transaction.
    pub async fn get_parts(
        &self,
        namespace: Namespace,
        key: &[u8],
        parts: &[u32],
    ) -> crate::Result<Option<Bytes>> {
        self.get_parts_engine(namespace, key, parts)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn get_parts_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
        parts: &[u32],
    ) -> Result<Option<Bytes>> {
        self.txn()?
            .get_parts(&prefix_key(namespace, key), parts)
            .await
    }

    pub(crate) async fn get_for_update_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
    ) -> Result<Option<Bytes>> {
        self.txn()?
            .get_for_update(&prefix_key(namespace, key))
            .await
    }

    /// Check if a key exists with namespace prefix.
    pub async fn has(&self, namespace: Namespace, key: &[u8]) -> crate::Result<bool> {
        self.has_engine(namespace, key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn has_engine(&self, namespace: Namespace, key: &[u8]) -> Result<bool> {
        self.txn()?.has(&prefix_key(namespace, key)).await
    }

    /// Get value size with namespace prefix.
    pub async fn get_size(&self, namespace: Namespace, key: &[u8]) -> crate::Result<Option<usize>> {
        self.get_size_engine(namespace, key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn get_size_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
    ) -> Result<Option<usize>> {
        self.txn()?.get_size(&prefix_key(namespace, key)).await
    }

    /// Set a value with namespace prefix.
    pub async fn set(&self, namespace: Namespace, key: &[u8], value: &[u8]) -> crate::Result<()> {
        self.set_engine(namespace, key, value)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn set_engine(
        &self,
        namespace: Namespace,
        key: &[u8],
        value: &[u8],
    ) -> Result<()> {
        let key = prefix_key(namespace, key);
        let written = self.txn()?.set_shared(&key, value).await;
        self.note_write(&key, written.is_ok()).await?;
        written
    }

    /// Delete a key with namespace prefix.
    pub async fn delete(&self, namespace: Namespace, key: &[u8]) -> crate::Result<()> {
        self.delete_engine(namespace, key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn delete_engine(&self, namespace: Namespace, key: &[u8]) -> Result<()> {
        let key = prefix_key(namespace, key);
        let deleted = self.txn()?.delete_shared(&key).await;
        self.note_write(&key, deleted.is_ok()).await?;
        deleted
    }

    /// Create an iterator with namespace prefix.
    pub async fn iterator(
        &self,
        namespace: Namespace,
        opts: IterOptions,
    ) -> crate::Result<Box<dyn Iterator>> {
        self.iterator_engine(namespace, opts)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn iterator_engine(
        &self,
        namespace: Namespace,
        opts: IterOptions,
    ) -> Result<Box<dyn Iterator>> {
        let opts = if self.scans_validated.load(Ordering::Relaxed) {
            opts.with_validation(true)
        } else {
            opts
        };
        let iter = self
            .txn()?
            .iterator(prefix_iter_options(namespace, opts))
            .await?;
        Ok(Box::new(NamespacedIterator { iter, namespace }))
    }

    /// Get from rootstore (no namespace prefix).
    pub async fn root_get(&self, key: &[u8]) -> crate::Result<Option<Bytes>> {
        self.root_get_engine(key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn root_get_engine(&self, key: &[u8]) -> Result<Option<Bytes>> {
        self.txn()?.get(key).await
    }

    /// Set in rootstore (no namespace prefix).
    pub async fn root_set(&self, key: &[u8], value: &[u8]) -> crate::Result<()> {
        self.root_set_engine(key, value)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn root_set_engine(&self, key: &[u8], value: &[u8]) -> Result<()> {
        let written = self.txn()?.set_shared(key, value).await;
        self.note_write(key, written.is_ok()).await?;
        written
    }

    /// Delete from rootstore (no namespace prefix).
    pub async fn root_delete(&self, key: &[u8]) -> crate::Result<()> {
        self.root_delete_engine(key)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn root_delete_engine(&self, key: &[u8]) -> Result<()> {
        let deleted = self.txn()?.delete_shared(key).await;
        self.note_write(key, deleted.is_ok()).await?;
        deleted
    }

    /// Register `callback` to run once if the transaction commits. A
    /// read-only transaction refuses ordered work.
    pub async fn on_commit(&self, callback: OnCommit) -> crate::Result<()> {
        self.on_commit_engine(callback)
            .await
            .map_err(crate::Error::Engine)
    }

    pub(crate) async fn on_commit_engine(&self, callback: OnCommit) -> Result<()> {
        self.queued.on_commit(callback)
    }

    /// Check if readonly.
    pub async fn is_readonly(&self) -> bool {
        self.txn.as_ref().is_none_or(|txn| txn.is_readonly())
    }

    /// Consume self and return the underlying transaction, with the callbacks
    /// registered through views settled into it.
    pub fn into_txn(mut self) -> Box<dyn Txn> {
        if let Err(error) = self.settle() {
            // Unreachable: each callback was checked against this
            // transaction when it was registered.
            tracing::error!(%error, "a callback registered through a view was refused");
        }
        match self.txn.take() {
            Some(txn) => txn,
            // `txn` is taken only here, and this consumes `self`.
            None => unreachable!("a shared transaction is turned back into its transaction once"),
        }
    }
}

impl Drop for SharedTxn {
    /// Ending with its last view, the transaction still gets the callbacks
    /// registered through views: its abort callbacks run when it drops.
    fn drop(&mut self) {
        if let Err(error) = self.settle() {
            tracing::error!(%error, "a callback registered through a view was refused");
        }
    }
}

/// A [`NamespaceView`] that does not keep its transaction in use.
#[derive(Clone)]
pub struct WeakNamespaceView {
    txn: std::sync::Weak<SharedTxn>,
    namespace: Namespace,
    projection_context: Option<defra_core::RequestContext>,
    projection_staged: Option<Arc<AtomicU32>>,
    projection_inputs: Option<Arc<dyn ProjectionAcpInputs>>,
}

impl WeakNamespaceView {
    /// The view, while its transaction has not been committed, rolled back or
    /// dropped.
    pub fn upgrade(&self) -> Option<NamespaceView> {
        self.txn.upgrade().map(|txn| NamespaceView {
            txn,
            namespace: self.namespace,
            projection_context: self.projection_context.clone(),
            projection_staged: self.projection_staged.clone(),
            projection_inputs: self.projection_inputs.clone(),
        })
    }
}

/// A view into a specific namespace of a shared transaction.
pub struct NamespaceView {
    txn: Arc<SharedTxn>,
    namespace: Namespace,
    projection_context: Option<defra_core::RequestContext>,
    projection_staged: Option<Arc<AtomicU32>>,
    projection_inputs: Option<Arc<dyn ProjectionAcpInputs>>,
}

impl NamespaceView {
    /// Bind the actor admitted by the request boundary to this operation's
    /// view. The actor is never stored on the transaction or shared by turns.
    pub fn with_projection_context(mut self, context: &defra_core::RequestContext) -> Self {
        self.projection_context = Some(context.clone());
        self
    }

    pub fn projection_actor(&self) -> Option<&str> {
        self.projection_context
            .as_ref()
            .and_then(|context| context.identity())
    }

    pub fn projection_context(&self) -> Option<&defra_core::RequestContext> {
        self.projection_context.as_ref()
    }

    pub fn with_projection_staged(mut self, staged: Arc<AtomicU32>) -> Self {
        self.projection_staged = Some(staged);
        self
    }

    pub fn projection_staged(&self) -> Option<Arc<AtomicU32>> {
        self.projection_staged.clone()
    }

    pub fn with_projection_inputs(mut self, inputs: Arc<dyn ProjectionAcpInputs>) -> Self {
        self.projection_inputs = Some(inputs);
        self
    }

    pub fn projection_inputs(&self) -> Option<&dyn ProjectionAcpInputs> {
        self.projection_inputs.as_deref()
    }
    /// This view's transaction wrote a node access control tuple: register
    /// what its [`NodeAccessWrites`] owes at commit, if it has one.
    pub fn node_access_written(&self) -> crate::Result<()> {
        (match &self.txn.node_access_writes {
            Some(writes) => self.txn.queued.on_commit(writes.written()),
            None => Ok(()),
        })
        .map_err(crate::Error::Engine)
    }

    /// The immutable owner context shared by this transaction's namespace views.
    pub fn owner_context(&self) -> Option<&dyn OwnerContext> {
        self.txn.owner_context.as_deref()
    }

    pub async fn merge(&self, key: &[u8], operand: &[u8]) -> crate::Result<()> {
        self.txn
            .merge_engine(self.namespace, key, operand)
            .await
            .map_err(crate::Error::Engine)
    }

    pub async fn append(
        &self,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> crate::Result<()> {
        (self
            .txn
            .append_engine(self.namespace, log, entry, once_key)
            .await)
            .map_err(crate::Error::Engine)
    }

    pub async fn truncate_log(
        &self,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> crate::Result<()> {
        (self
            .txn
            .truncate_log_engine(self.namespace, log, positions)
            .await)
            .map_err(crate::Error::Engine)
    }

    pub async fn appended(&self, log: &storage::corekv::AppendLog) -> crate::Result<Vec<Vec<u8>>> {
        (self.txn.appended_engine(self.namespace, log).await).map_err(crate::Error::Engine)
    }

    /// Create a new namespace view.
    pub fn new(txn: Arc<SharedTxn>, namespace: Namespace) -> Self {
        Self {
            txn,
            namespace,
            projection_context: None,
            projection_staged: None,
            projection_inputs: None,
        }
    }

    /// The CRDT types of the node whose store the transaction runs on.
    pub fn crdts(&self) -> &storage::Crdts {
        self.txn.crdts()
    }

    /// See [`SharedTxn::set_scans_validated`]; it applies to every view of
    /// the transaction.
    pub fn set_scans_validated(&self, validated: bool) {
        self.txn.set_scans_validated(validated);
    }

    /// See [`SharedTxn::scans_validated`]; it applies to every view of
    /// the transaction.
    pub fn scans_validated(&self) -> bool {
        self.txn.scans_validated()
    }

    /// View a different namespace of the same transaction.
    ///
    /// Lets a caller holding one view reach a sibling namespace without
    /// threading the transaction (or a second view) through its signature.
    pub fn sibling(&self, namespace: Namespace) -> Self {
        Self {
            txn: self.txn.clone(),
            namespace,
            projection_context: self.projection_context.clone(),
            projection_staged: self.projection_staged.clone(),
            projection_inputs: self.projection_inputs.clone(),
        }
    }

    /// A handle to this view that does not keep the transaction in use, so
    /// the transaction can still commit or roll back while it is held.
    pub fn downgrade(&self) -> WeakNamespaceView {
        WeakNamespaceView {
            txn: Arc::downgrade(&self.txn),
            namespace: self.namespace,
            projection_context: self.projection_context.clone(),
            projection_staged: self.projection_staged.clone(),
            projection_inputs: self.projection_inputs.clone(),
        }
    }

    /// Get a value.
    pub async fn get(&self, key: &[u8]) -> crate::Result<Option<Bytes>> {
        (self.txn.get_engine(self.namespace, key).await).map_err(crate::Error::Engine)
    }

    /// Read logical parts while retaining this view's namespace.
    pub async fn get_parts(&self, key: &[u8], parts: &[u32]) -> crate::Result<Option<Bytes>> {
        (self.txn.get_parts_engine(self.namespace, key, parts).await).map_err(crate::Error::Engine)
    }

    /// Read a value whose read decides this transaction even when it writes
    /// nothing ([`storage::corekv::Reader::get_for_update`]).
    pub async fn get_for_update(&self, key: &[u8]) -> crate::Result<Option<Bytes>> {
        (self.txn.get_for_update_engine(self.namespace, key).await).map_err(crate::Error::Engine)
    }

    /// Check if a key exists.
    pub async fn has(&self, key: &[u8]) -> crate::Result<bool> {
        (self.txn.has_engine(self.namespace, key).await).map_err(crate::Error::Engine)
    }

    /// Get value size.
    pub async fn get_size(&self, key: &[u8]) -> crate::Result<Option<usize>> {
        (self.txn.get_size_engine(self.namespace, key).await).map_err(crate::Error::Engine)
    }

    /// Set a value.
    pub async fn set(&self, key: &[u8], value: &[u8]) -> crate::Result<()> {
        (self.txn.set_engine(self.namespace, key, value).await).map_err(crate::Error::Engine)
    }

    /// Delete a key.
    pub async fn delete(&self, key: &[u8]) -> crate::Result<()> {
        (self.txn.delete_engine(self.namespace, key).await).map_err(crate::Error::Engine)
    }

    /// Create an iterator.
    pub async fn iterator(&self, opts: IterOptions) -> crate::Result<Box<dyn Iterator>> {
        (self.txn.iterator_engine(self.namespace, opts).await).map_err(crate::Error::Engine)
    }

    /// Register `callback` to run once if the shared transaction commits.
    pub async fn on_commit(&self, callback: OnCommit) -> crate::Result<()> {
        (self.txn.on_commit_engine(callback).await).map_err(crate::Error::Engine)
    }
}

impl Clone for NamespaceView {
    fn clone(&self) -> Self {
        Self {
            txn: self.txn.clone(),
            namespace: self.namespace,
            projection_context: self.projection_context.clone(),
            projection_staged: self.projection_staged.clone(),
            projection_inputs: self.projection_inputs.clone(),
        }
    }
}

impl storage::corekv::private::Sealed for NamespaceView {}

/// Implement Reader trait for NamespaceView to enable index operations.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Reader for NamespaceView {
    async fn get(&self, key: &[u8]) -> Result<Option<Bytes>> {
        self.txn.get_engine(self.namespace, key).await
    }

    async fn get_parts(&self, key: &[u8], parts: &[u32]) -> Result<Option<Bytes>> {
        self.txn.get_parts_engine(self.namespace, key, parts).await
    }

    async fn get_for_update(&self, key: &[u8]) -> Result<Option<Bytes>> {
        self.txn.get_for_update_engine(self.namespace, key).await
    }

    async fn has(&self, key: &[u8]) -> Result<bool> {
        self.txn.has_engine(self.namespace, key).await
    }

    async fn get_size(&self, key: &[u8]) -> Result<Option<usize>> {
        self.txn.get_size_engine(self.namespace, key).await
    }

    async fn iterator(&self, opts: IterOptions) -> Result<Box<dyn Iterator>> {
        self.txn.iterator_engine(self.namespace, opts).await
    }
}

/// Implement Writer trait for NamespaceView to enable index operations.
///
/// Writes go through the shared transaction, which takes them by `&self`.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Writer for NamespaceView {
    async fn merge_shared(&self, key: &[u8], operand: &[u8]) -> Result<()> {
        self.txn.merge_engine(self.namespace, key, operand).await
    }

    async fn append_shared(
        &self,
        log: &storage::corekv::AppendLog,
        entry: &[u8],
        once_key: Option<&[u8]>,
    ) -> Result<()> {
        self.txn
            .append_engine(self.namespace, log, entry, once_key)
            .await
    }

    async fn truncate_log_shared(
        &self,
        log: &storage::corekv::AppendLog,
        positions: std::ops::RangeInclusive<u64>,
    ) -> Result<()> {
        self.txn
            .truncate_log_engine(self.namespace, log, positions)
            .await
    }

    async fn appended(&self, log: &storage::corekv::AppendLog) -> Result<Vec<Vec<u8>>> {
        self.txn.appended_engine(self.namespace, log).await
    }

    async fn set_shared(&self, key: &[u8], value: &[u8]) -> Result<()> {
        self.txn.set_engine(self.namespace, key, value).await
    }

    async fn delete_shared(&self, key: &[u8]) -> Result<()> {
        self.txn.delete_engine(self.namespace, key).await
    }
}

/// A view into the rootstore (no namespace prefix).
pub struct RootView {
    txn: Arc<SharedTxn>,
}

impl RootView {
    /// Create a new root view.
    pub fn new(txn: Arc<SharedTxn>) -> Self {
        Self { txn }
    }

    /// Get a value.
    pub async fn get(&self, key: &[u8]) -> crate::Result<Option<Bytes>> {
        (self.txn.root_get_engine(key).await).map_err(crate::Error::Engine)
    }

    /// Set a value.
    pub async fn set(&self, key: &[u8], value: &[u8]) -> crate::Result<()> {
        (self.txn.root_set_engine(key, value).await).map_err(crate::Error::Engine)
    }

    /// Delete a key.
    pub async fn delete(&self, key: &[u8]) -> crate::Result<()> {
        (self.txn.root_delete_engine(key).await).map_err(crate::Error::Engine)
    }
}

/// A prolly publication staged through the root view commits with the rest
/// of its transaction (`Publication::stage`).
impl storage::stores::prolly_nodes::ProllyTxn for RootView {
    fn read<'txn>(
        &'txn self,
        key: &'txn [u8],
    ) -> storage::stores::prolly_nodes::ProllyTxnFuture<'txn, Option<Bytes>> {
        Box::pin(self.txn.root_get_engine(key))
    }

    fn write<'txn>(
        &'txn mut self,
        key: &'txn [u8],
        value: &'txn [u8],
    ) -> storage::stores::prolly_nodes::ProllyTxnFuture<'txn, ()> {
        Box::pin(self.txn.root_set_engine(key, value))
    }

    fn remove<'txn>(
        &'txn mut self,
        key: &'txn [u8],
    ) -> storage::stores::prolly_nodes::ProllyTxnFuture<'txn, ()> {
        Box::pin(self.txn.root_delete_engine(key))
    }
}

/// Helper to prefix a key with namespace.
fn prefix_key(namespace: Namespace, key: &[u8]) -> Vec<u8> {
    let mut prefixed = Vec::with_capacity(1 + key.len());
    prefixed.push(namespace.prefix());
    prefixed.extend_from_slice(key);
    prefixed
}

/// Helper to unprefix a key.
fn unprefix_key(namespace: Namespace, key: &[u8]) -> Result<Vec<u8>> {
    check_prefix(namespace, key)?;
    Ok(key[1..].to_vec())
}

/// Fails unless `key` starts with the namespace byte.
fn check_prefix(namespace: Namespace, key: &[u8]) -> Result<()> {
    if key.is_empty() {
        return Err(Error::EmptyKey);
    }
    if key[0] != namespace.prefix() {
        return Err(Error::Other(format!(
            "Key has wrong prefix: expected {:?} (0x{:02x}), got 0x{:02x}",
            namespace.prefix() as char,
            namespace.prefix(),
            key[0]
        )));
    }
    Ok(())
}

/// Helper to prefix iterator options.
fn prefix_iter_options(namespace: Namespace, opts: IterOptions) -> IterOptions {
    let unbounded = opts.prefix().is_none() && opts.start().is_none() && opts.end().is_none();
    let prefixed_opts = opts.map_keys(|key| prefix_key(namespace, key));
    if unbounded {
        prefixed_opts.with_prefix(vec![namespace.prefix()])
    } else {
        prefixed_opts
    }
}

/// Iterator that strips namespace prefix from keys.
struct NamespacedIterator {
    iter: Box<dyn Iterator>,
    namespace: Namespace,
}

impl storage::corekv::private::Sealed for NamespacedIterator {}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl Iterator for NamespacedIterator {
    async fn next(&mut self) -> Result<Option<storage::corekv::KvPair>> {
        match self.iter.next().await? {
            Some(pair) => {
                let unprefixed_key = unprefix_key(self.namespace, &pair.key)?;
                Ok(Some(storage::corekv::KvPair {
                    key: unprefixed_key,
                    value: pair.value,
                }))
            }
            None => Ok(None),
        }
    }

    async fn next_page(
        &mut self,
        max_entries: usize,
        max_bytes: usize,
        out: &mut Vec<storage::corekv::KvPair>,
    ) -> Result<bool> {
        let from = out.len();
        let more = self.iter.next_page(max_entries, max_bytes, out).await?;
        for pair in &mut out[from..] {
            check_prefix(self.namespace, &pair.key)?;
            pair.key.drain(..1);
        }
        Ok(more)
    }

    async fn close(&mut self) -> Result<()> {
        self.iter.close().await
    }

    async fn seek(&mut self, key: &[u8]) -> Result<bool> {
        let prefixed_key = prefix_key(self.namespace, key);
        self.iter.seek(&prefixed_key).await
    }

    async fn reset(&mut self) -> Result<()> {
        self.iter.reset().await
    }

    fn is_valid(&self) -> bool {
        self.iter.is_valid()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use storage::corekv::Store;
    use storage::RegolithStore;

    #[test]
    fn test_shared_txn_namespace_isolation() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = store.new_txn(false).await.unwrap();
            let shared = SharedTxn::new(txn, storage::Crdts::default());

            // Write to datastore namespace
            shared
                .set(Namespace::Datastore, b"key", b"datastore_value")
                .await
                .unwrap();

            // Write to systemstore namespace
            shared
                .set(Namespace::Systemstore, b"key", b"systemstore_value")
                .await
                .unwrap();

            // Read back - each should see its own value
            assert_eq!(
                shared.get(Namespace::Datastore, b"key").await.unwrap(),
                Some(Bytes::from_static(b"datastore_value"))
            );
            assert_eq!(
                shared.get(Namespace::Systemstore, b"key").await.unwrap(),
                Some(Bytes::from_static(b"systemstore_value"))
            );
        })
        .unwrap()
    }

    #[test]
    fn test_namespace_view() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = store.new_txn(false).await.unwrap();
            let shared = SharedTxn::new(txn, storage::Crdts::default());

            let ds = NamespaceView::new(shared.clone(), Namespace::Datastore);
            let ss = NamespaceView::new(shared.clone(), Namespace::Systemstore);

            // Write through views
            ds.set(b"key", b"datastore_value").await.unwrap();
            ss.set(b"key", b"systemstore_value").await.unwrap();

            // Read back
            assert_eq!(
                ds.get(b"key").await.unwrap(),
                Some(Bytes::from_static(b"datastore_value"))
            );
            assert_eq!(
                ss.get(b"key").await.unwrap(),
                Some(Bytes::from_static(b"systemstore_value"))
            );
        })
        .unwrap()
    }

    #[test]
    fn test_root_view_sees_prefixed() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = store.new_txn(false).await.unwrap();
            let shared = SharedTxn::new(txn, storage::Crdts::default());

            let ds = NamespaceView::new(shared.clone(), Namespace::Datastore);
            let root = RootView::new(shared.clone());

            // Write through datastore view
            ds.set(b"mykey", b"value").await.unwrap();

            // Root should see it with 'd' prefix
            let value = root.get(b"dmykey").await.unwrap();
            assert_eq!(value, Some(Bytes::from_static(b"value")));
        })
        .unwrap()
    }

    #[test]
    fn test_namespace_iterator() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = store.new_txn(false).await.unwrap();
            let shared = SharedTxn::new(txn, storage::Crdts::default());

            let ds = NamespaceView::new(shared.clone(), Namespace::Datastore);

            // Write multiple keys
            ds.set(b"key1", b"value1").await.unwrap();
            ds.set(b"key2", b"value2").await.unwrap();
            ds.set(b"key3", b"value3").await.unwrap();

            // Iterate
            let mut iter = ds.iterator(IterOptions::new()).await.unwrap();
            let mut count = 0;
            while let Some(pair) = iter.next().await.unwrap() {
                assert!(pair.key.starts_with(b"key"));
                count += 1;
            }
            assert_eq!(count, 3);
        })
        .unwrap()
    }

    /// Every write a transaction makes to a key a collection view is read
    /// from is counted, whichever path makes it, and so is a savepoint
    /// rollback, which takes writes back; a write anywhere else is not.
    #[test]
    fn catalog_writes_count_every_write_to_a_view_key() {
        workers::block_on(async {
            let store = RegolithStore::in_memory().unwrap();
            let txn = store.new_txn(false).await.unwrap();
            let mut shared = SharedTxn::new(txn, storage::Crdts::default());
            let system = NamespaceView::new(shared.clone(), Namespace::Systemstore);
            let data = NamespaceView::new(shared.clone(), Namespace::Datastore);

            system.set(b"/d/s/1", b"doc").await.unwrap();
            system.set(b"/seq/collection", b"1").await.unwrap();
            data.set(b"/collection/name/Users", b"v").await.unwrap();
            shared.root_set(b"d/collection/id/v", b"{}").await.unwrap();
            assert_eq!(shared.catalog_writes(), 0);

            system.set(b"/collection/name/Users", b"v").await.unwrap();
            assert_eq!(shared.catalog_writes(), 1);
            system.delete(b"/collection/id/v").await.unwrap();
            assert_eq!(shared.catalog_writes(), 2);
            system.set(b"/a/s/users/1", b"1").await.unwrap();
            assert_eq!(shared.catalog_writes(), 3);
            system.set(b"/reindex/owed/users", b"{}").await.unwrap();
            assert_eq!(shared.catalog_writes(), 4);
            shared
                .root_set(b"s/collection/shortID/users", b"1")
                .await
                .unwrap();
            assert_eq!(shared.catalog_writes(), 5);
            shared.root_delete(b"s/a/r/users/1").await.unwrap();
            assert_eq!(shared.catalog_writes(), 6);

            drop((system, data));
            let shared_mut = Arc::get_mut(&mut shared).unwrap();
            shared_mut.set_savepoint().unwrap();
            shared_mut.rollback_to_savepoint().unwrap();
            assert_eq!(shared.catalog_writes(), 7);
        })
        .unwrap()
    }
}
