//! Transaction registry trait and no-op implementation.

use std::any::Any;
use std::time::Duration;

use async_trait::async_trait;
use defra_core::RequestContext;
use serde::{Deserialize, Serialize};
use storage::corekv::{MaybeSend, MaybeSendSync};

use crate::error::TransactionError;

use super::handle::TransactionHandle;
use super::turn::TxnJob;

/// A transaction job result erased across the registry boundary.
#[cfg(not(target_arch = "wasm32"))]
pub type TxnValue = Box<dyn Any + Send>;

/// A transaction job result erased across the registry boundary.
#[cfg(target_arch = "wasm32")]
pub type TxnValue = Box<dyn Any>;

fn erase_txn_job<T>(job: TxnJob<T>) -> TxnJob<TxnValue>
where
    T: MaybeSend + 'static,
{
    Box::new(move |turn| {
        let output = job(turn);
        Box::pin(async move { Box::new(output.await) as TxnValue })
    })
}

fn typed_txn_value<T>(value: TxnValue) -> crate::Result<T>
where
    T: MaybeSend + 'static,
{
    value.downcast::<T>().map(|value| *value).map_err(|_| {
        TransactionError::execution("transaction job returned a value of an unexpected type").into()
    })
}

/// Registry for managing active transactions.
///
/// The database layer implements this. A transaction lives where the registry
/// keeps it, and every request for it runs there, one at a time, in the
/// order the requests arrived ([`run`](Self::run)); nothing outside the
/// registry ever holds the transaction. A transaction belongs to the
/// identity of the context that began it, and only a request carrying that
/// identity reaches it again.
///
/// Each call comes twice: `*_as` takes the [`RequestContext`] of the request
/// it serves, and the plain form runs in [`RequestContext::ambient`]. An
/// implementation that tracks ownership overrides both forms; the `*_as`
/// defaults run the plain form inside [`RequestContext::mirror`].
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait TransactionRegistry: MaybeSendSync + 'static {
    /// Begin a new transaction.
    ///
    /// Returns a handle that names it to [`run`](Self::run),
    /// [`commit`](Self::commit) and [`rollback`](Self::discard).
    async fn begin(&self, readonly: bool) -> crate::Result<TransactionHandle>;

    /// [`Self::begin`] for the request `context` serves.
    async fn begin_as(
        &self,
        context: &RequestContext,
        readonly: bool,
    ) -> crate::Result<TransactionHandle> {
        context.mirror(self.begin(readonly)).await
    }

    /// Runs `job` on the transaction `handle` names, where it lives: after
    /// every request for it that arrived earlier and before every one that
    /// arrives later. A job still running after `timeout` is stopped, its
    /// statement undone, and the call fails with an execution error. A
    /// handle the caller does not own is not found.
    async fn run_erased(
        &self,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<TxnValue>,
    ) -> crate::Result<TxnValue> {
        let _ = (handle, timeout, job);
        Err(
            TransactionError::not_supported("transactions are not supported in this configuration")
                .into(),
        )
    }

    /// Erased form of [`Self::run`] for the request `context` serves.
    async fn run_as_erased(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<TxnValue>,
    ) -> crate::Result<TxnValue> {
        context.mirror(self.run_erased(handle, timeout, job)).await
    }

    async fn run<T>(
        &self,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        Self: Sized,
        T: MaybeSend + 'static,
    {
        let value = self.run_erased(handle, timeout, erase_txn_job(job)).await?;
        typed_txn_value(value)
    }

    /// [`Self::run`] for the request `context` serves.
    async fn run_as<T>(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        Self: Sized,
        T: MaybeSend + 'static,
    {
        let value = self
            .run_as_erased(context, handle, timeout, erase_txn_job(job))
            .await?;
        typed_txn_value(value)
    }

    /// Erased form of [`Self::read`].
    async fn read_erased(
        &self,
        timeout: Option<Duration>,
        job: TxnJob<TxnValue>,
    ) -> crate::Result<TxnValue> {
        let _ = (timeout, job);
        Err(
            TransactionError::not_supported("transactions are not supported in this configuration")
                .into(),
        )
    }

    /// Erased form of [`Self::read_as`] for the request `context` serves.
    async fn read_as_erased(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<TxnValue>,
    ) -> crate::Result<TxnValue> {
        context.mirror(self.read_erased(timeout, job)).await
    }

    /// Runs `job` against a read-only snapshot of its own, which no other
    /// request sees and nothing registers: a standalone query's implicit
    /// read. `timeout` stops it as [`run`](Self::run) does.
    async fn read<T>(&self, timeout: Option<Duration>, job: TxnJob<T>) -> crate::Result<T>
    where
        Self: Sized,
        T: MaybeSend + 'static,
    {
        let value = self.read_erased(timeout, erase_txn_job(job)).await?;
        typed_txn_value(value)
    }

    /// [`Self::read`] for the request `context` serves.
    async fn read_as<T>(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        Self: Sized,
        T: MaybeSend + 'static,
    {
        let value = self
            .read_as_erased(context, timeout, erase_txn_job(job))
            .await?;
        typed_txn_value(value)
    }

    /// Commit a transaction, after every request for it that arrived earlier.
    ///
    /// After commit, the handle names nothing.
    async fn commit(&self, handle: &TransactionHandle) -> crate::Result<()>;

    /// [`Self::commit`] for the request `context` serves.
    async fn commit_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        context.mirror(self.commit(handle)).await
    }

    /// Commit a transaction whose caller's wait may be dropped: the commit
    /// begins even if that wait ends first, while later transactions stay
    /// fenced until it lands. An implementation without a detached owner may
    /// fall back to [`Self::commit_as`], whose cancellation contract is then
    /// its own.
    async fn commit_detached_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        self.commit_as(context, handle).await
    }

    /// [`Self::commit_as`], in one step where the transaction lives, unless
    /// a provider that cannot join the transaction told it owners
    /// ([`ObservedOwners`](super::ObservedOwners)): then nothing is
    /// committed, the transaction stays open, and the requests behind those
    /// answers come back for the edge to read again and hand to
    /// [`Self::commit_confirmed_as`]. Empty when it committed.
    async fn commit_unless_told_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<Vec<crate::prepared::PreparedInputRequest>> {
        self.commit_as(context, handle).await.map(|()| Vec::new())
    }

    /// [`Self::commit_as`] for a transaction that used provider owner
    /// answers: it commits only when every one is confirmed as exactly itself
    /// by `confirmations`, the provider's answers read again at the edge.
    /// Otherwise it is rolled back and the call fails with a conflict naming
    /// [`OwnerChanged`](super::OwnerChanged).
    async fn commit_confirmed_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        confirmations: Vec<super::OwnerAnswer>,
    ) -> crate::Result<()> {
        let _ = (context, handle, confirmations);
        Err(TransactionError::not_supported(
            "confirming document owners at commit is not supported in this configuration",
        )
        .into())
    }

    /// Rollback a transaction, after every request for it that arrived
    /// earlier.
    ///
    /// After rollback, the handle names nothing.
    async fn discard(&self, handle: &TransactionHandle) -> crate::Result<()>;

    /// [`Self::discard`] for the request `context` serves.
    async fn discard_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<()> {
        context.mirror(self.discard(handle)).await
    }

    /// The outcome of the transaction `handle` names for the request `context`
    /// serves: `open` while it can still be used, `committing` while a
    /// queued commit is in progress, `committed` or `aborted` once that
    /// outcome is known, and `unknown` when the caller does not own it or the
    /// ID names no transaction of this node start.
    async fn outcome_as(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
    ) -> crate::Result<TransactionOutcome> {
        let _ = (context, handle);
        Err(TransactionError::not_supported(
            "transaction outcomes are not supported in this configuration",
        )
        .into())
    }

    /// Create the collections `sdl` defines in the transaction `context`
    /// carries. They are visible to requests in it, and to others once it
    /// commits.
    async fn add_collection_as(
        &self,
        context: &RequestContext,
        sdl: &str,
        if_exists: schema::IfExists,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        let _ = (context, sdl, if_exists);
        Err(TransactionError::not_supported(
            "transaction-scoped schema changes are not supported in this configuration",
        )
        .into())
    }

    /// The collection versions `selector` picks for the caller `context`
    /// names, in the transaction it carries if it carries one (its own
    /// uncommitted writes included), ordered by name then version ID.
    async fn get_collections_as(
        &self,
        context: &RequestContext,
        selector: &schema::CollectionSelector,
    ) -> crate::Result<Vec<schema::CollectionVersion>> {
        let _ = (context, selector);
        Err(TransactionError::not_supported(
            "collection reads are not supported in this configuration",
        )
        .into())
    }

    /// Go's `checkNodeAccess`: refuse unless the caller `context` names
    /// holds `permission`, and each permission Go checks before it, with
    /// `not authorized to perform operation. Permission: <first missing>`.
    /// The grants are read in the transaction `context` carries if it
    /// carries one, so the decision is validated at its commit. A registry
    /// with no node access control, as this default, refuses nothing.
    async fn check_node_access_as(
        &self,
        context: &RequestContext,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        let _ = (context, permission);
        Ok(())
    }

    /// [`Self::check_node_access_as`] for `permissions` in order in one
    /// evaluation.
    async fn check_node_permissions_as(
        &self,
        context: &RequestContext,
        permissions: &[acp::nac::NodePermission],
    ) -> crate::Result<()> {
        for &permission in permissions {
            self.check_node_access_as(context, permission).await?;
        }
        Ok(())
    }

    /// Whether node access control is currently enabled on the backing node.
    /// Defaults to `true` so implementations that do not know remain fail-closed.
    fn nac_enabled(&self) -> bool {
        true
    }

    /// [`Self::check_node_access_as`] evaluated against
    /// `collection:<collection_id>` (node arm first, then collection relations).
    async fn check_collection_access_as(
        &self,
        context: &RequestContext,
        _collection_id: &str,
        permission: acp::nac::NodePermission,
    ) -> crate::Result<()> {
        self.check_node_access_as(context, permission).await
    }

    /// [`Self::check_collection_access_as`] for `permissions` in order in one
    /// evaluation.
    async fn check_collection_permissions_as(
        &self,
        context: &RequestContext,
        collection_id: &str,
        permissions: &[acp::nac::NodePermission],
    ) -> crate::Result<()> {
        for &permission in permissions {
            self.check_collection_access_as(context, collection_id, permission)
                .await?;
        }
        Ok(())
    }

    /// Apply the Go collection patch `patch`, with `migration` as the
    /// migration to the version it adds, for the caller `context` names.
    async fn patch_collection_as(
        &self,
        context: &RequestContext,
        patch: &str,
        migration: Option<lens::LensConfig>,
    ) -> crate::Result<()> {
        let _ = (context, patch, migration);
        Err(TransactionError::not_supported(
            "collection patches are not supported in this configuration",
        )
        .into())
    }

    /// Define index `name` (generated when `None`) of `kind` over `fields` of
    /// collection `collection` in the transaction `context` carries; its
    /// backfill runs once that transaction commits.
    async fn create_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: Option<&str>,
        fields: Vec<schema::IndexedFieldDescription>,
        kind: schema::IndexKind,
    ) -> crate::Result<schema::IndexDescription> {
        let _ = (context, collection, name, fields, kind);
        Err(TransactionError::not_supported(
            "index changes inside a transaction are not supported in this configuration",
        )
        .into())
    }

    /// Drop index `name` of collection `collection` in the transaction
    /// `context` carries; its entries go once that transaction commits.
    async fn drop_index_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
        name: &str,
    ) -> crate::Result<()> {
        let _ = (context, collection, name);
        Err(TransactionError::not_supported(
            "index changes inside a transaction are not supported in this configuration",
        )
        .into())
    }

    /// Collection `collection` and its index actions by index ID, as the
    /// transaction `context` carries sees them.
    async fn indexes_in_txn_as(
        &self,
        context: &RequestContext,
        collection: &str,
    ) -> crate::Result<(
        schema::CollectionVersion,
        rapidhash::RapidHashMap<u32, defra_core::ActionExecution>,
    )> {
        let _ = (context, collection);
        Err(TransactionError::not_supported(
            "index reads inside a transaction are not supported in this configuration",
        )
        .into())
    }

    /// Make collection version `version_id` its collection's active one, for
    /// the caller `context` names, in the transaction it carries if any.
    async fn set_active_collection_version_as(
        &self,
        context: &RequestContext,
        version_id: &str,
    ) -> crate::Result<()> {
        let _ = (context, version_id);
        Err(TransactionError::not_supported(
            "collection activation is not supported in this configuration",
        )
        .into())
    }

    /// Remove the documents of collection `name` that `filter` matches, or
    /// all of them, for the caller `context` names. Go's
    /// `Collection.Truncate`, which is not transactional.
    async fn truncate_collection_as(
        &self,
        context: &RequestContext,
        name: &str,
        filter: Option<&crate::documents::Filter>,
    ) -> crate::Result<()> {
        let _ = (context, name, filter);
        Err(TransactionError::not_supported(
            "collection truncate is not supported in this configuration",
        )
        .into())
    }

    /// Hard-delete the documents of collection `name` named by `doc_ids`, in
    /// the transaction `context` carries when it carries one; how many were
    /// purged. Their block history is pruned unless the collection is
    /// branchable. Go shinzo's `Collection.PurgeByDocIDs`.
    async fn purge_by_doc_ids_as(
        &self,
        context: &RequestContext,
        name: &str,
        doc_ids: &[document::DocID],
    ) -> crate::Result<usize> {
        let _ = (context, name, doc_ids);
        Err(TransactionError::not_supported(
            "document purge is not supported in this configuration",
        )
        .into())
    }

    /// Add the YAML DAC `policy` with the identity acting in `context` as its
    /// creator; its ID. Go's `AddDACPolicy`, which is not transactional.
    async fn add_dac_policy_as(
        &self,
        context: &RequestContext,
        policy: &str,
        nonce: Option<acp::PolicyNonce>,
    ) -> crate::Result<String> {
        let _ = (context, policy, nonce);
        Err(
            TransactionError::not_supported("DAC policies are not supported in this configuration")
                .into(),
        )
    }

    /// Every DAC policy the node holds, for the caller `context` names.
    async fn list_dac_policies_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<Vec<acp::Policy>> {
        let _ = context;
        Err(
            TransactionError::not_supported("DAC policies are not supported in this configuration")
                .into(),
        )
    }

    /// The DAC policy `policy_id`, for the caller `context` names; `None`
    /// when no ACP has it.
    async fn get_dac_policy_as(
        &self,
        context: &RequestContext,
        policy_id: &str,
    ) -> crate::Result<Option<acp::Policy>> {
        let _ = (context, policy_id);
        Err(
            TransactionError::not_supported("DAC policies are not supported in this configuration")
                .into(),
        )
    }

    /// The remote ACP's light client status, for the caller `context` names.
    async fn acp_light_client_status_as(
        &self,
        context: &RequestContext,
    ) -> crate::Result<acp::LightClientStatus> {
        let _ = context;
        Err(
            TransactionError::not_supported("DAC policies are not supported in this configuration")
                .into(),
        )
    }

    /// The node's NAC status, for the caller `context` names. Go's
    /// `GetNACStatus`.
    async fn nac_status_as(&self, context: &RequestContext) -> crate::Result<acp::nac::NacStatus> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Every way `subject` holds each node permission, for a caller who is
    /// `subject`, an admin, or holds `NacStatus`.
    async fn explain_nac_subject_as(
        &self,
        context: &RequestContext,
        subject: &str,
    ) -> crate::Result<Vec<acp::nac::PermissionProvenance>> {
        let _ = (context, subject);
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Turn NAC off for the caller `context` names. Go's `DisableNAC`.
    async fn disable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Turn NAC back on for the caller `context` names. Go's `ReEnableNAC`.
    async fn re_enable_nac_as(&self, context: &RequestContext) -> crate::Result<()> {
        let _ = context;
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Give `target_actor` `relation` on the node, the caller `context`
    /// names asking; whether it existed already. Go's
    /// `AddNACActorRelationship`.
    async fn add_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Stage a source-specific node permission in the explicit transaction.
    async fn change_nac_source_permission_as(
        &self,
        context: &RequestContext,
        edge: &crate::txn::SourcePermission,
    ) -> crate::Result<bool> {
        let _ = (context, edge);
        Err(TransactionError::not_supported(
            "transactional node source permissions are unavailable",
        )
        .into())
    }

    /// Take `relation` on the node from `target_actor`, the caller `context`
    /// names asking; whether it was there. Go's
    /// `DeleteNACActorRelationship`.
    async fn delete_nac_actor_relationship_as(
        &self,
        context: &RequestContext,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Give `target_actor` (a named DID) `relation` (`reader` only) on
    /// `collection`, the caller `context` names asking; whether it existed
    /// already.
    async fn add_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, collection, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Take `relation` (`reader` only) on `collection` from `target_actor`
    /// (a named DID), the caller `context` names asking; whether it was there.
    async fn delete_nac_collection_relationship_as(
        &self,
        context: &RequestContext,
        collection: &str,
        relation: &str,
        target_actor: &str,
    ) -> crate::Result<bool> {
        let _ = (context, collection, relation, target_actor);
        Err(TransactionError::not_supported(
            "node access control is not supported in this configuration",
        )
        .into())
    }

    /// Register the lens migration `config` (JSON) in the transaction
    /// `context` carries, if any; the transform ID.
    async fn set_migration_as(
        &self,
        context: &RequestContext,
        config: &str,
    ) -> crate::Result<String> {
        let _ = (context, config);
        Err(TransactionError::not_supported(
            "transaction-scoped migrations are not supported in this configuration",
        )
        .into())
    }

    /// Register the standalone lens `config` in the transaction `context` carries, if any; the transform ID.
    async fn add_lens_as(
        &self,
        context: &RequestContext,
        config: lens::LensConfig,
    ) -> crate::Result<String> {
        let _ = (context, config);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported in this configuration",
        )
        .into())
    }

    /// The lenses the transaction `context` carries sees, as the JSON map from transform ID to module.
    async fn list_lenses_as(&self, context: &RequestContext) -> crate::Result<String> {
        let _ = context;
        Err(TransactionError::not_supported(
            "this transaction operation is not supported in this configuration",
        )
        .into())
    }

    /// Delete the collections `targets` names in the transaction `context` carries.
    async fn delete_collections_as(
        &self,
        context: &RequestContext,
        targets: Vec<String>,
        active_only: bool,
    ) -> crate::Result<()> {
        let _ = (context, targets, active_only);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported in this configuration",
        )
        .into())
    }

    /// Set whether collection version `version_id` is active, in the transaction `context` carries.
    async fn set_collection_active_as(
        &self,
        context: &RequestContext,
        version_id: &str,
        is_active: bool,
    ) -> crate::Result<schema::CollectionVersion> {
        let _ = (context, version_id, is_active);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported in this configuration",
        )
        .into())
    }

    /// Verify the signature of block `cid` against `public_key` in the transaction `context` carries. `key_type` is `ed25519`, `secp256k1` or `secp256r1`.
    async fn verify_block_signature_as(
        &self,
        context: &RequestContext,
        document_acp: std::sync::Arc<dyn acp::DocumentACP>,
        cid: &str,
        public_key: &str,
        key_type: &str,
        caller: &acp::Identity,
    ) -> crate::Result<()> {
        let _ = (context, document_acp, cid, public_key, key_type, caller);
        Err(TransactionError::not_supported(
            "this transaction operation is not supported in this configuration",
        )
        .into())
    }

    /// Let go of a transaction without committing its writes, at once and
    /// without waiting: no later request finds it, and it ends after the
    /// requests already queued for it. Must be idempotent and work without
    /// an async runtime (a guard's destructor calls it).
    fn abandon(&self, handle: &TransactionHandle);
}

/// Typed helpers on an erased registry. The trait's generic `run` and `read`
/// methods need `Self: Sized` to keep the trait object-safe, so callers that
/// hold `dyn TransactionRegistry` use these inherent forwarding methods.
impl dyn TransactionRegistry {
    /// Runs `job` on the transaction `handle` names.
    pub async fn run_typed<T>(
        &self,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        T: MaybeSend + 'static,
    {
        let value = self.run_erased(handle, timeout, erase_txn_job(job)).await?;
        typed_txn_value(value)
    }

    /// Runs `job` on the transaction `handle` names for `context`.
    pub async fn run_as_typed<T>(
        &self,
        context: &RequestContext,
        handle: &TransactionHandle,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        T: MaybeSend + 'static,
    {
        let value = self
            .run_as_erased(context, handle, timeout, erase_txn_job(job))
            .await?;
        typed_txn_value(value)
    }

    /// Runs `job` against a read-only snapshot of its own.
    pub async fn read_typed<T>(&self, timeout: Option<Duration>, job: TxnJob<T>) -> crate::Result<T>
    where
        T: MaybeSend + 'static,
    {
        let value = self.read_erased(timeout, erase_txn_job(job)).await?;
        typed_txn_value(value)
    }

    /// Runs `job` against a read-only snapshot of its own for `context`.
    pub async fn read_as_typed<T>(
        &self,
        context: &RequestContext,
        timeout: Option<Duration>,
        job: TxnJob<T>,
    ) -> crate::Result<T>
    where
        T: MaybeSend + 'static,
    {
        let value = self
            .read_as_erased(context, timeout, erase_txn_job(job))
            .await?;
        typed_txn_value(value)
    }
}

/// The client-visible state of an explicit transaction's finalization.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransactionOutcome {
    /// No commit was queued.
    Open,
    /// A commit was queued and may still land.
    Committing,
    /// The commit landed.
    Committed,
    /// The transaction ended without a commit.
    Aborted,
    /// The commit failed while the engine made it durable: it may have
    /// landed. Final: only a read after a restart tells which.
    Indeterminate,
}

impl TransactionOutcome {
    /// The wire name the outcome query returns.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Committing => "committing",
            Self::Committed => "committed",
            Self::Aborted => "aborted",
            Self::Indeterminate => "indeterminate",
        }
    }
}

/// What a client may infer about a write or commit after an error.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WriteOutcome {
    /// The write did not run and may be sent again.
    Aborted,
    /// The write may have landed and must not be replayed blindly.
    Indeterminate,
    /// The server cannot tell whether the write or commit landed.
    Unknown,
    /// A typed commit conflict was decided before the commit record.
    TransactionConflictAborted,
}

impl WriteOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Aborted => "aborted",
            Self::Indeterminate => "indeterminate",
            Self::Unknown => "unknown",
            Self::TransactionConflictAborted => "transaction_conflict_aborted",
        }
    }

    /// The wire outcome a typed commit decision carries; `None` when the
    /// commit landed, since only a failure reports one. This is the one
    /// conversion from the engine's class to the wire's
    /// (`defra.txn.commit_outcome`).
    pub fn of_commit(outcome: defra_core::CommitOutcome) -> Option<Self> {
        match outcome {
            defra_core::CommitOutcome::Committed => None,
            defra_core::CommitOutcome::NotCommitted => Some(Self::Aborted),
            defra_core::CommitOutcome::Indeterminate => Some(Self::Indeterminate),
        }
    }

    /// The typed class this value names; `None` for the values that are not
    /// a commit's answer (`unknown`, `transaction_conflict_aborted`). The
    /// inverse of [`Self::of_commit`].
    pub fn to_commit_outcome(self) -> Option<defra_core::CommitOutcome> {
        match self {
            Self::Aborted => Some(defra_core::CommitOutcome::NotCommitted),
            Self::Indeterminate => Some(defra_core::CommitOutcome::Indeterminate),
            Self::Unknown | Self::TransactionConflictAborted => None,
        }
    }
}

/// A no-op transaction registry that doesn't support transactions.
///
/// This is used when transactions aren't needed or available.
#[derive(Debug, Clone, Default)]
pub struct NoOpTransactionRegistry;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl TransactionRegistry for NoOpTransactionRegistry {
    fn abandon(&self, _handle: &TransactionHandle) {}

    async fn begin(&self, _readonly: bool) -> crate::Result<TransactionHandle> {
        Err(
            TransactionError::not_supported("transactions are not supported in this configuration")
                .into(),
        )
    }

    async fn commit(&self, _handle: &TransactionHandle) -> crate::Result<()> {
        Err(
            TransactionError::not_supported("transactions are not supported in this configuration")
                .into(),
        )
    }

    async fn discard(&self, _handle: &TransactionHandle) -> crate::Result<()> {
        Err(
            TransactionError::not_supported("transactions are not supported in this configuration")
                .into(),
        )
    }
}
