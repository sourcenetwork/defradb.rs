use async_trait::async_trait;

use crate::did::Did;
use crate::thread_bounds::{MaybeBoxFuture, MaybeSendSync};

use super::StorePolicyOptions;
use crate::error::Result;
use crate::types::{ObjectRef, Policy, Relationship, Subject};

/// Trait for Zanzibar policy and relationship storage.
///
/// Provides operations for:
/// - Policy storage and retrieval
/// - Relationship tuple storage
/// - Relationship queries (for permission evaluation)
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ZanzibarStore: MaybeSendSync {
    /// Whether this store participates in an application's storage transaction.
    fn supports_transactions(&self) -> bool {
        false
    }

    /// The store itself, for a host that reads from it what this crate's
    /// engine does not (a view another evaluator reads). `None` unless the
    /// store opts in.
    fn as_any(&self) -> Option<&dyn std::any::Any> {
        None
    }

    /// Open one snapshot for a complete standalone authorization operation.
    /// A store already bound to a caller's transaction returns `None`.
    async fn begin_scope(&self, _readonly: bool) -> Result<Option<Box<dyn ZanzibarScope>>> {
        Ok(None)
    }

    /// Run `attempt` on a fresh write scope per try and commit the try that
    /// wins; a lost commit runs it again, `max_attempts` tries in all. The
    /// inner result is the winning try's value or the refusal that ended it.
    /// A store already bound to a caller's transaction returns `None`.
    #[cfg_attr(
        all(dylint_lib = "defra_code_shape", not(test)),
        expect(
            crate_result,
            reason = "dyn-compatible extension forwards caller-owned values and refusals unchanged; store failures use the Zanzibar Result"
        )
    )]
    async fn transact(
        &self,
        _max_attempts: u32,
        _attempt: ScopeAttempt,
    ) -> Result<Option<ScopeOutcome>> {
        Ok(None)
    }

    /// The revision of `policy_id` a check on `object_id` reads, for a store
    /// whose tuples are a view of a relationship log: the revision in force
    /// for the object's collection. `None` when the store keeps no revision
    /// per object, or the object has no create in the log.
    async fn object_revision(
        &self,
        _policy_id: &str,
        _resource: &str,
        _object_id: &str,
    ) -> Result<Option<String>> {
        Ok(None)
    }

    /// Whether the store's tuples of `policy_id` are a view of a relationship
    /// log, which registers every object once the log creates it: an object
    /// it does not register is then one the log does not know yet, not a
    /// public one.
    async fn logs_objects(&self, _policy_id: &str) -> Result<bool> {
        Ok(false)
    }

    /// The policy body of revision `revision` of `policy_id`, under the
    /// policy's ID, as [`Self::object_revision`] names it.
    async fn revision_policy(&self, _policy_id: &str, _revision: &str) -> Result<Option<Policy>> {
        Ok(None)
    }

    async fn store_policy(&self, policy: &Policy) -> Result<()>;

    /// Replace the stored body of `policy`, under its ID, leaving every
    /// relationship untouched. Used to upgrade the stored built-in NAC policy
    /// in place when its definition changes.
    ///
    /// Answers `true` only when it wrote: a body already equal to the stored
    /// one writes nothing, and a policy ID the store does not hold writes
    /// nothing either, so a node whose NAC was never configured is left alone
    /// rather than given a policy with no owner. A store that serves
    /// concurrent writers decides and writes in one transaction, so a lost
    /// commit is reported as one; `MemoryZanzibarStore` is a single-writer
    /// fixture and documents that it decides from the value it read.
    ///
    /// Every store implements this: a wrapper that forwards
    /// [`Self::store_policy`] but not this one would turn a startup upgrade
    /// into a silent no-op, so there is no default.
    async fn replace_policy(&self, policy: &Policy) -> Result<bool>;

    async fn store_policy_with_options(
        &self,
        policy: &Policy,
        options: &StorePolicyOptions,
    ) -> Result<()> {
        if options.validate {
            policy.validate()?;
        }
        if options.enforce_dpi {
            policy.validate_dpi()?;
        }
        self.store_policy(policy).await
    }

    async fn get_policy(&self, policy_id: &str) -> Result<Option<Policy>>;

    /// Whether a policy is stored under `policy_id`, without parsing it.
    async fn has_policy(&self, policy_id: &str) -> Result<bool> {
        Ok(self.get_policy(policy_id).await?.is_some())
    }

    async fn list_policies(&self) -> Result<Vec<Policy>>;

    /// Return the next policy-ID counter value, advancing the stored counter.
    async fn next_policy_counter(&self) -> Result<u64>;

    async fn delete_policy(&self, policy_id: &str) -> Result<bool>;

    async fn store_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<()>;

    async fn delete_relationship(&self, policy_id: &str, rel: &Relationship) -> Result<bool>;

    async fn has_relationship(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Subject,
    ) -> Result<bool>;

    async fn check_permission_direct(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
        subject: &Did,
    ) -> Result<bool>;

    async fn get_relation_subjects(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<Subject>>;

    async fn get_relation_targets(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
        relation: &str,
    ) -> Result<Vec<ObjectRef>>;

    async fn delete_object_relationships(
        &self,
        policy_id: &str,
        resource: &str,
        object_id: &str,
    ) -> Result<()>;

    /// Record `rel`'s subject-first index entry, beside the tuple the caller
    /// wrote. A tuple without an entry is invisible to
    /// [`Self::objects_with_relation_subject`]; a store that serves concurrent
    /// writers writes it blind, so it never conflicts with the tuples around
    /// it.
    async fn store_relationship_index(&self, _policy_id: &str, _rel: &Relationship) -> Result<()> {
        Ok(())
    }

    /// Remove `rel`'s subject-first index entry, beside the tuple the caller
    /// removed.
    async fn delete_relationship_index(&self, _policy_id: &str, _rel: &Relationship) -> Result<()> {
        Ok(())
    }

    /// The object IDs of `resource` that carry `relation` aimed at
    /// `subject`, read from the subject-first index in `policy_id`. The scan
    /// decides the set it returns, so a store that serves concurrent writers
    /// scans validated: a write into the scanned range that commits first
    /// aborts the caller. The range is one subject's entries, so an unrelated
    /// identity's writes never abort it.
    async fn objects_with_relation_subject(
        &self,
        _policy_id: &str,
        _resource: &str,
        _relation: &str,
        _subject: &Subject,
    ) -> Result<Vec<String>> {
        // A snapshot read cannot validate what it scanned, so a store not
        // bound to a caller's transaction refuses rather than decide a set
        // it cannot protect.
        Err(crate::Error::DecidingScanOutsideTransaction)
    }
}

/// Owns commit/discard for a standalone authorization operation. Dropping the
/// scope without committing must discard every staged change.
#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
pub trait ZanzibarScope: crate::thread_bounds::MaybeSend {
    fn store(&self) -> std::sync::Arc<dyn ZanzibarStore>;
    async fn commit(self: Box<Self>) -> Result<()>;
}

/// What one try of [`ZanzibarStore::transact`] ends with, boxed so a store
/// carries any caller's value or refusal.
#[cfg(not(target_arch = "wasm32"))]
pub type ScopeValue = Box<dyn std::any::Any + Send>;
#[cfg(target_arch = "wasm32")]
pub type ScopeValue = Box<dyn std::any::Any>;

/// The winning try's value, or the refusal that ended the transaction
/// without a retry.
pub type ScopeOutcome = std::result::Result<ScopeValue, ScopeValue>;

/// One try of [`ZanzibarStore::transact`], run on that try's scope.
#[cfg(not(target_arch = "wasm32"))]
pub type ScopeAttempt = Box<
    dyn FnMut(std::sync::Arc<dyn ZanzibarStore>) -> MaybeBoxFuture<'static, ScopeOutcome> + Send,
>;
#[cfg(target_arch = "wasm32")]
pub type ScopeAttempt =
    Box<dyn FnMut(std::sync::Arc<dyn ZanzibarStore>) -> MaybeBoxFuture<'static, ScopeOutcome>>;
