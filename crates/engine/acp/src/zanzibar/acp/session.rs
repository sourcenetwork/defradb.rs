//! Per-query bitmask [`acp_contract::ReadAccessSession`] for [`ZanzibarDocumentACP`].
//!
//! Binds once to the scan's transaction snapshot (`acpstore`), loads the policy
//! once, evaluates complex expressions with an isolated per-check budget matching
//! [`ZanzibarDocumentACP::check_doc_access`], and memoizes branchable collection
//! fallback decisions.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use async_trait::async_trait;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use zanzibar::expression::RelationExpression;
use zanzibar::lookup::PolicyLookupTable;
use zanzibar::store::ZanzibarStore;
use zanzibar::types::Subject;

use acp_contract::{
    clear_mask, set_all_bits, set_bit, words_for, AccessCandidate, AccessPlan, DocumentPermission,
    Identity, ReadAccessError, ReadAccessResult, ReadAccessScope, ReadAccessSession,
};

use super::{ZanzibarDocumentACP, OWNER_RELATION};
use crate::zanzibar::store::TransactionZanzibarStore;

const READ_RELATIONS: [&str; 3] = [
    DocumentPermission::Read.as_str(),
    DocumentPermission::Update.as_str(),
    DocumentPermission::Delete.as_str(),
];

/// Maximum recursion depth allowed for static fast-path analysis (well below
/// Zanzibar's `MAX_EVALUATION_DEPTH = 64` so fast-path shortcuts can never
/// mask a depth or work-budget error in the full evaluator).
const MAX_FAST_PATH_DEPTH: usize = 16;

/// Explicit byte budget for the single-pass full-scan visibility preload cache.
/// Once estimated heap bytes of `denied` + `complex` exceed this cap, the
/// session falls back cleanly to bounded per-document evaluation.
pub(crate) const MAX_PRELOAD_VISIBILITY_BYTES: usize = 32 * 1024 * 1024;

static PRELOAD_FALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
static PRELOAD_BYTES_ALLOCATED: AtomicU64 = AtomicU64::new(0);

/// Returns `true` iff `target_rel` is the very first direct leaf evaluated by
/// `expr` within bounded acyclic depth (with zero preceding sibling arms or
/// fallible operators). When `true`, an O(1) point check on `target_rel` cannot
/// skip any earlier arm that could fail with a depth, step, or lookup error.
#[allow(clippy::too_many_arguments)]
fn is_first_direct_leaf(
    lookup: &PolicyLookupTable,
    policy_id: &str,
    resource: &str,
    current_rel: &str,
    expr: &RelationExpression,
    target_rel: &str,
    active_stack: &mut RapidHashSet<String>,
    depth: usize,
) -> bool {
    if depth >= MAX_FAST_PATH_DEPTH {
        return false;
    }
    match expr {
        RelationExpression::This => current_rel == target_rel,
        RelationExpression::ComputedUserset { relation } => {
            if !active_stack.insert(relation.clone()) {
                return false;
            }
            let ok = lookup
                .get_expression(policy_id, resource, relation)
                .is_ok_and(|sub| {
                    is_first_direct_leaf(
                        lookup,
                        policy_id,
                        resource,
                        relation,
                        sub,
                        target_rel,
                        active_stack,
                        depth + 1,
                    )
                });
            active_stack.remove(relation);
            ok
        }
        RelationExpression::Union(arms) => arms.first().is_some_and(|first| {
            is_first_direct_leaf(
                lookup,
                policy_id,
                resource,
                current_rel,
                first,
                target_rel,
                active_stack,
                depth + 1,
            )
        }),
        _ => false,
    }
}

/// Collect direct relation names whose stored tuple on the object unconditionally
/// grants `expr` in exact left-to-right evaluation order, stopping immediately at
/// any expression that could fail on Zanzibar depth, work, or lookup limits
/// (`TupleToUserset`, `FixedTargetUserset`, `Intersection`, `Difference`, cycles,
/// missing relations, or depth >= `MAX_FAST_PATH_DEPTH`).
///
/// Returns `true` iff the entire `expr` is a bounded acyclic `{This, ComputedUserset, Union}`
/// DAG whose arms can safely precede later `Union` arms or later `READ_RELATIONS`.
#[allow(clippy::too_many_arguments)]
fn collect_safe_direct_grants(
    lookup: &PolicyLookupTable,
    policy_id: &str,
    resource: &str,
    current_rel: &str,
    expr: &RelationExpression,
    active_stack: &mut RapidHashSet<String>,
    depth: usize,
    out: &mut RapidHashSet<String>,
) -> bool {
    if depth >= MAX_FAST_PATH_DEPTH {
        return false;
    }
    match expr {
        RelationExpression::This => {
            out.insert(current_rel.to_owned());
            true
        }
        RelationExpression::ComputedUserset { relation } => {
            if !active_stack.insert(relation.clone()) {
                return false;
            }
            let Ok(sub) = lookup.get_expression(policy_id, resource, relation) else {
                active_stack.remove(relation);
                return false;
            };
            let ok = collect_safe_direct_grants(
                lookup,
                policy_id,
                resource,
                relation,
                sub,
                active_stack,
                depth + 1,
                out,
            );
            active_stack.remove(relation);
            ok
        }
        RelationExpression::Union(arms) => {
            for arm in arms {
                if !collect_safe_direct_grants(
                    lookup,
                    policy_id,
                    resource,
                    current_rel,
                    arm,
                    active_stack,
                    depth + 1,
                    out,
                ) {
                    return false;
                }
            }
            true
        }
        _ => false,
    }
}

/// Returns `true` iff `expr` is guaranteed to evaluate to `Ok(false)` (without
/// returning `Ok(true)` OR any depth/lookup error) when the object has no tuples
/// other than `owner` (and the subject does not match `owner`).
fn expr_denies_without_non_owner_tuples(
    lookup: &PolicyLookupTable,
    policy_id: &str,
    resource: &str,
    expr: &RelationExpression,
    active_stack: &mut RapidHashSet<String>,
    depth: usize,
) -> bool {
    if depth >= MAX_FAST_PATH_DEPTH {
        return false;
    }
    match expr {
        RelationExpression::This => true,
        RelationExpression::ComputedUserset { relation } => {
            if relation == OWNER_RELATION {
                return true;
            }
            if !active_stack.insert(relation.clone()) {
                // Zanzibar cycle truncation returns `(false, true)` without erroring.
                return true;
            }
            let ok = lookup
                .get_expression(policy_id, resource, relation)
                .is_ok_and(|sub| {
                    expr_denies_without_non_owner_tuples(
                        lookup,
                        policy_id,
                        resource,
                        sub,
                        active_stack,
                        depth + 1,
                    )
                });
            active_stack.remove(relation);
            ok
        }
        RelationExpression::TupleToUserset { tuple_relation, .. } => {
            tuple_relation != OWNER_RELATION
        }
        RelationExpression::Union(arms) => arms.iter().all(|arm| {
            expr_denies_without_non_owner_tuples(
                lookup,
                policy_id,
                resource,
                arm,
                active_stack,
                depth + 1,
            )
        }),
        RelationExpression::Intersection(arms) => {
            !arms.is_empty()
                && arms.iter().all(|arm| {
                    expr_denies_without_non_owner_tuples(
                        lookup,
                        policy_id,
                        resource,
                        arm,
                        active_stack,
                        depth + 1,
                    )
                })
        }
        RelationExpression::FixedTargetUserset { .. } | RelationExpression::Difference { .. } => {
            false
        }
        _ => false,
    }
}

#[derive(Clone, Default)]
struct PolicyFastPaths {
    /// `owner` is the very first evaluated leaf of `"read"` (bounded acyclic depth),
    /// so an O(1) point check on `owner` can never bypass an earlier failing arm.
    owner_first_in_read: bool,
    /// `owner` appears in the infallible direct-grant prefix of `READ_RELATIONS`.
    owner_grants_read: bool,
    /// Every relation in `READ_RELATIONS` is guaranteed to return `Ok(false)` when
    /// the object has only non-matching `owner` tuple(s) and zero non-owner tuples.
    unshared_denies_read: bool,
    /// Non-owner `This` relations in the infallible direct-grant prefix of `READ_RELATIONS`.
    direct_grant_relations: Vec<String>,
}

impl PolicyFastPaths {
    fn analyze(lookup: &PolicyLookupTable, policy_id: &str, resource: &str) -> Self {
        // Only enable direct-owner fast paths when `owner` itself is a plain `This`
        // relation (ZanzibarDocumentACP only writes `Subject::Entity` tuples on `owner`).
        let owner_is_direct_this = matches!(
            lookup.get_expression(policy_id, resource, OWNER_RELATION),
            Ok(RelationExpression::This)
        );
        if !owner_is_direct_this {
            return Self::default();
        }
        let mut exprs = Vec::with_capacity(READ_RELATIONS.len());
        for rel in READ_RELATIONS {
            let Ok(expr) = lookup.get_expression(policy_id, resource, rel) else {
                return Self::default();
            };
            exprs.push((rel, expr));
        }

        let mut first_stack = RapidHashSet::new();
        first_stack.insert(READ_RELATIONS[0].to_owned());
        let owner_first_in_read = is_first_direct_leaf(
            lookup,
            policy_id,
            resource,
            READ_RELATIONS[0],
            exprs[0].1,
            OWNER_RELATION,
            &mut first_stack,
            1,
        );

        let mut direct_set = RapidHashSet::new();
        let mut prefix_infallible = true;
        let mut unshared_denies = true;
        for (rel, expr) in exprs {
            if prefix_infallible {
                let mut active = RapidHashSet::new();
                active.insert(rel.to_owned());
                prefix_infallible = collect_safe_direct_grants(
                    lookup,
                    policy_id,
                    resource,
                    rel,
                    expr,
                    &mut active,
                    1,
                    &mut direct_set,
                );
            }
            let mut active_deny = RapidHashSet::new();
            active_deny.insert(rel.to_owned());
            if !expr_denies_without_non_owner_tuples(
                lookup,
                policy_id,
                resource,
                expr,
                &mut active_deny,
                1,
            ) {
                unshared_denies = false;
            }
        }
        let owner_grants_read = direct_set.remove(OWNER_RELATION);
        let direct_grant_relations = direct_set.into_iter().collect();
        Self {
            owner_first_in_read,
            owner_grants_read,
            unshared_denies_read: unshared_denies,
            direct_grant_relations,
        }
    }
}

struct PreloadedVisibility {
    denied: RapidHashSet<String>,
    complex: RapidHashSet<String>,
    #[cfg(test)]
    bytes: usize,
}

pub(crate) struct ZanzibarReadSession {
    acp: ZanzibarDocumentACP,
    store: Arc<dyn ZanzibarStore>,
    tx_store: Option<Arc<TransactionZanzibarStore>>,
    scope: ReadAccessScope,
    subject: Did,
    actor_hash: Option<String>,
    wildcard_hash: String,
    /// Reusable key/prefix scratch buffer pre-seeded with `/zanzibar/{policy}/rel/{resource}/`.
    key_buf: Vec<u8>,
    base_prefix_len: usize,
    /// Parsed policy engine for fallback evaluation. Each `(object_id, relation)` check
    /// runs `PermissionEngine::check` with a fresh `CheckCache` so evaluation depth and
    /// step budgets match `ZanzibarDocumentACP::check_doc_access` identically.
    engine: Option<zanzibar::PermissionEngine>,
    fast_paths: Option<PolicyFastPaths>,
    policy_load_failed: bool,
    max_preload_bytes: usize,
    preloaded: Option<PreloadedVisibility>,
    preload_fell_back: bool,
    branchable_collection_allowed: Option<bool>,
}

impl ZanzibarReadSession {
    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    pub(crate) fn new(
        acp: &ZanzibarDocumentACP,
        scope: ReadAccessScope,
        acpstore: Option<datastore::NamespaceView>,
    ) -> Self {
        let (bound, tx_store) = match acpstore {
            Some(view) if acp.store.supports_transactions() => {
                // Match Volcano SSI semantics: read-only snapshots use unvalidated reads,
                // while explicit read-write transactions validate ACP reads at commit.
                let concrete = Arc::new(if scope.read_only {
                    TransactionZanzibarStore::new_unvalidated(view)
                } else {
                    TransactionZanzibarStore::new(view)
                });
                let tx_dyn: Arc<dyn ZanzibarStore> = concrete.clone();
                (acp.scoped(tx_dyn), Some(concrete))
            }
            _ => (
                ZanzibarDocumentACP {
                    store: acp.store.clone(),
                    engine: acp.engine.sharing(acp.store.clone()),
                },
                None,
            ),
        };
        let store = bound.store.clone();
        let subject = scope.identity.did().cloned().unwrap_or_else(Did::wildcard);
        let actor_hash = scope
            .identity
            .did()
            .map(|did| Subject::Entity(did.clone()).storage_hash());
        let wildcard_hash = Subject::Wildcard.storage_hash();
        let base_prefix = format!("/zanzibar/{}/rel/{}/", scope.policy_id, scope.resource_name);
        let base_prefix_len = base_prefix.len();
        let mut key_buf = Vec::with_capacity(base_prefix_len + 96);
        key_buf.extend_from_slice(base_prefix.as_bytes());
        Self {
            acp: bound,
            store,
            tx_store,
            scope,
            subject,
            actor_hash,
            wildcard_hash,
            key_buf,
            base_prefix_len,
            engine: None,
            fast_paths: None,
            policy_load_failed: false,
            max_preload_bytes: MAX_PRELOAD_VISIBILITY_BYTES,
            preloaded: None,
            preload_fell_back: false,
            branchable_collection_allowed: None,
        }
    }

    #[cfg(test)]
    pub(crate) fn with_max_preload_bytes(mut self, max_bytes: usize) -> Self {
        self.max_preload_bytes = max_bytes;
        self
    }

    #[cfg(test)]
    pub(crate) fn preloaded_bytes(&self) -> Option<usize> {
        self.preloaded.as_ref().map(|p| p.bytes)
    }

    #[cfg(test)]
    pub(crate) fn preload_fell_back(&self) -> bool {
        self.preload_fell_back
    }

    async fn ensure_policy_loaded(&mut self) -> crate::Result<()> {
        if self.fast_paths.is_some() {
            return Ok(());
        }
        let engine = match self
            .acp
            .ensure_policy(&self.scope.policy_id, &self.scope.resource_name)
            .await
        {
            Ok(e) => e,
            Err(err) => {
                // Memoize only stable policy-definition failures (not transient storage
                // or provider errors) so non-strict mode logs once instead of repeating
                // per registered document while allowing transient failures to recover.
                if matches!(
                    err,
                    crate::Error::PolicyNotFound(_)
                        | crate::Error::ResourceNotFound(_)
                        | crate::Error::InvalidPolicy(_)
                        | crate::Error::InvalidExpression(_)
                        | crate::Error::PolicyValidation(_)
                        | crate::Error::PolicyYaml(_)
                ) {
                    self.policy_load_failed = true;
                }
                return Err(err);
            }
        };
        let fp = PolicyFastPaths::analyze(
            &engine.lookup,
            &self.scope.policy_id,
            &self.scope.resource_name,
        );
        self.engine = Some(engine);
        self.fast_paths = Some(fp);
        Ok(())
    }

    async fn evaluate_with_engine(&mut self, object_id: &str) -> crate::Result<bool> {
        self.ensure_policy_loaded().await?;
        let engine = self.engine.as_ref().expect("engine initialized");
        for rel in READ_RELATIONS {
            if engine
                .check(
                    &self.scope.policy_id,
                    &self.scope.resource_name,
                    object_id,
                    rel,
                    &self.subject,
                )
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    async fn collection_allowed(&mut self) -> crate::Result<bool> {
        if self.tx_store.is_some() {
            if let Some(allowed) = self.branchable_collection_allowed {
                return Ok(allowed);
            }
        }
        let col_id = self.scope.collection_id.clone();
        let allowed = self.allows_object(&col_id).await?.unwrap_or(true);
        if self.tx_store.is_some() {
            self.branchable_collection_allowed = Some(allowed);
        }
        Ok(allowed)
    }

    /// Evaluate a single object under this session's snapshot.
    /// Returns `Ok(None)` when the object is unregistered (public).
    async fn allows_object(&mut self, object_id: &str) -> crate::Result<Option<bool>> {
        if let Some(tx_store) = self.tx_store.clone() {
            // 1. O(1) point owner check before any prefix scan: only shortcuts directly
            // when `owner` is the very first evaluated leaf of `"read"` so earlier arms
            // can never be skipped.
            let try_owner_point_check = self.actor_hash.is_some()
                && self
                    .fast_paths
                    .as_ref()
                    .is_none_or(|fp| fp.owner_first_in_read);
            if try_owner_point_check {
                if let Some(actor_hash) = self.actor_hash.as_deref() {
                    self.key_buf.truncate(self.base_prefix_len);
                    self.key_buf.extend_from_slice(object_id.as_bytes());
                    self.key_buf.extend_from_slice(b"/owner/");
                    self.key_buf.extend_from_slice(actor_hash.as_bytes());
                    if tx_store.has_raw_key(&self.key_buf).await? {
                        // The object is confirmed registered; lazily load the policy if
                        // not yet validated so unregistered public docs never trigger it.
                        if self.policy_load_failed && !self.scope.strict {
                            return Ok(Some(false));
                        }
                        self.ensure_policy_loaded().await?;
                        if self
                            .fast_paths
                            .as_ref()
                            .expect("fast paths initialized")
                            .owner_first_in_read
                        {
                            return Ok(Some(true));
                        }
                        return Ok(Some(self.evaluate_with_engine(object_id).await?));
                    }
                }
            }

            // 2. Single keys-only prefix scan over `/zanzibar/<policy>/rel/<resource>/<object>/`:
            // resolves public docs, owner docs, direct shared docs (`reader`/`updater`/`deleter`
            // and wildcard `*`), and unshared private docs in 1 KV seek with zero JSON parsing.
            self.key_buf.truncate(self.base_prefix_len);
            self.key_buf.extend_from_slice(object_id.as_bytes());
            self.key_buf.push(b'/');
            let direct_rels = self
                .fast_paths
                .as_ref()
                .map(|fp| fp.direct_grant_relations.as_slice())
                .unwrap_or(&[]);
            let (has_owner, matches_owner, matches_direct_grant, has_non_owner) = tx_store
                .scan_object_access_summary(
                    &self.key_buf,
                    self.actor_hash.as_deref(),
                    &self.wildcard_hash,
                    direct_rels,
                )
                .await?;
            if !has_owner {
                return Ok(None);
            }
            if self.policy_load_failed && !self.scope.strict {
                return Ok(Some(false));
            }
            // Validate policy/resource lazily on the first registered object so missing
            // policies or non-DPI expressions match `ZanzibarDocumentACP::check_doc_access`.
            self.ensure_policy_loaded().await?;
            let fp = self.fast_paths.as_ref().expect("fast paths initialized");
            if (matches_owner && fp.owner_grants_read) || matches_direct_grant {
                return Ok(Some(true));
            }
            if !matches_owner && !has_non_owner && fp.unshared_denies_read {
                return Ok(Some(false));
            }
        } else {
            let owners = self
                .store
                .get_relation_subjects(
                    &self.scope.policy_id,
                    &self.scope.resource_name,
                    object_id,
                    OWNER_RELATION,
                )
                .await?;

            if owners.is_empty() {
                return Ok(None);
            }
            if self.policy_load_failed && !self.scope.strict {
                return Ok(Some(false));
            }

            self.ensure_policy_loaded().await?;
            let fp = self.fast_paths.as_ref().expect("fast paths initialized");
            if fp.owner_first_in_read {
                if let Identity::Authenticated(did) = &self.scope.identity {
                    if owners.iter().any(|s| s.as_entity() == Some(did)) {
                        return Ok(Some(true));
                    }
                }
            }
        }

        let granted = self.evaluate_with_engine(object_id).await?;
        Ok(Some(granted))
    }

    async fn allows_doc(&mut self, doc_id: &str) -> crate::Result<bool> {
        if let Some(preloaded) = &self.preloaded {
            if preloaded.denied.contains(doc_id) {
                return Ok(false);
            }
            if !preloaded.complex.contains(doc_id) {
                return Ok(true);
            }
            // Complex document (userset / arrow / difference): evaluate via PermissionEngine.
            return self.evaluate_with_engine(doc_id).await;
        }
        match self.allows_object(doc_id).await? {
            Some(allowed) => Ok(allowed),
            None => {
                if self.scope.is_branchable {
                    self.collection_allowed().await
                } else {
                    Ok(true)
                }
            }
        }
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl ReadAccessSession for ZanzibarReadSession {
    async fn plan(&mut self) -> ReadAccessResult<AccessPlan> {
        if self.scope.identity.is_authenticated() && self.scope.dac_bypass {
            return Ok(AccessPlan::AllowAll);
        }
        // For unfiltered read-only full scans on non-branchable collections, perform ONE
        // sequential `keys_only` pass over `/zanzibar/<policy>/rel/<resource>/` instead of
        // N per-document KV seeks + iterator opens.
        if self.scope.full_scan_hint && self.scope.read_only && !self.scope.is_branchable {
            if let Some(tx_store) = self.tx_store.clone() {
                let prefix = self.key_buf[..self.base_prefix_len].to_vec();
                let actor_hash = self.actor_hash.clone();
                let wildcard_hash = self.wildcard_hash.clone();
                let acp_ref = &self.acp;
                let policy_id = self.scope.policy_id.as_str();
                let resource_name = self.scope.resource_name.as_str();
                let scan_res = tx_store
                    .scan_resource_visibility(
                        &prefix,
                        actor_hash.as_deref(),
                        &wildcard_hash,
                        self.max_preload_bytes,
                        || async move {
                            let engine = acp_ref.ensure_policy(policy_id, resource_name).await?;
                            let fp =
                                PolicyFastPaths::analyze(&engine.lookup, policy_id, resource_name);
                            let owner_grants = fp.owner_grants_read;
                            let unshared_denies = fp.unshared_denies_read;
                            let direct_rels = fp.direct_grant_relations.clone();
                            Ok(((engine, fp), owner_grants, unshared_denies, direct_rels))
                        },
                    )
                    .await;
                match scan_res {
                    Ok(Some(None)) => {
                        // Zero registered tuples under this policy/resource: every doc is public!
                        return Ok(AccessPlan::AllowAll);
                    }
                    Ok(Some(Some(((engine, fp), denied, complex, used_bytes)))) => {
                        self.engine = Some(engine);
                        self.fast_paths = Some(fp);
                        PRELOAD_BYTES_ALLOCATED.fetch_add(used_bytes as u64, Ordering::Relaxed);
                        if denied.is_empty() && complex.is_empty() {
                            return Ok(AccessPlan::AllowAll);
                        }
                        self.preloaded = Some(PreloadedVisibility {
                            denied,
                            complex,
                            #[cfg(test)]
                            bytes: used_bytes,
                        });
                        return Ok(AccessPlan::FilterPages);
                    }
                    Ok(None) => {
                        self.preload_fell_back = true;
                        let fallbacks = PRELOAD_FALLBACK_COUNT.fetch_add(1, Ordering::Relaxed) + 1;
                        tracing::debug!(
                            policy_id = %self.scope.policy_id,
                            resource_name = %self.scope.resource_name,
                            max_preload_bytes = self.max_preload_bytes,
                            fallbacks,
                            "Full-scan visibility preload exceeded byte budget; falling back to per-document checks"
                        );
                    }
                    Err(err) if self.scope.strict => {
                        return Err(ReadAccessError::Unavailable {
                            retryable: matches!(err, crate::Error::ProviderUnavailable(_)),
                            message: err.to_string(),
                        });
                    }
                    Err(err) => {
                        tracing::warn!(
                            policy_id = %self.scope.policy_id,
                            resource_name = %self.scope.resource_name,
                            identity = %self.scope.identity,
                            %err,
                            "Full-scan visibility preload failed in ZanzibarReadSession; falling back to per-document checks"
                        );
                    }
                }
            }
        }
        // Policy loading is deferred lazily to the first registered document so empty
        // or all-public collections match Volcano semantics under `strict_access_reads`.
        Ok(AccessPlan::FilterPages)
    }

    async fn evaluate_mask(
        &mut self,
        candidates: &[AccessCandidate<'_>],
        out_mask: &mut [u64],
    ) -> ReadAccessResult<()> {
        if out_mask.len() < words_for(candidates.len()) {
            return Err(ReadAccessError::Internal(
                "access mask buffer shorter than candidate batch".into(),
            ));
        }
        if self.scope.identity.is_authenticated() && self.scope.dac_bypass {
            set_all_bits(out_mask, candidates.len());
            return Ok(());
        }
        clear_mask(out_mask, candidates.len());
        for (i, candidate) in candidates.iter().enumerate() {
            let Some(doc_id) = candidate.doc_id else {
                continue;
            };
            match self.allows_doc(doc_id).await {
                Ok(true) => set_bit(out_mask, i),
                Ok(false) => {}
                Err(err) if self.scope.strict => {
                    return Err(ReadAccessError::Unavailable {
                        retryable: matches!(err, crate::Error::ProviderUnavailable(_)),
                        message: err.to_string(),
                    });
                }
                Err(err) => {
                    tracing::warn!(
                        %doc_id,
                        policy_id = %self.scope.policy_id,
                        resource_name = %self.scope.resource_name,
                        identity = %self.scope.identity,
                        %err,
                        "Permission check failed in ZanzibarReadSession, denying access"
                    );
                }
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use zanzibar::types::{Policy, Relation, Resource};

    #[test]
    fn empty_intersection_does_not_classify_as_unshared_deny() {
        let policy = Policy::new("p1", "test").with_resource(
            Resource::new("users")
                .with_relation(Relation::direct(OWNER_RELATION))
                .with_relation(Relation::computed(
                    "read",
                    RelationExpression::Intersection(vec![]),
                ))
                .with_relation(Relation::computed(
                    "update",
                    RelationExpression::computed_userset(OWNER_RELATION),
                ))
                .with_relation(Relation::computed(
                    "delete",
                    RelationExpression::computed_userset(OWNER_RELATION),
                )),
        );
        let mut lookup = PolicyLookupTable::new();
        lookup.add_policy(&policy);
        let fp = PolicyFastPaths::analyze(&lookup, "p1", "users");
        assert!(
            !fp.unshared_denies_read,
            "empty Intersection evaluates to true in Zanzibar and must not trigger unshared deny"
        );
    }

    #[test]
    fn fallible_read_blocks_update_and_delete_direct_grant_shortcuts() {
        // `read` contains a TTU (`parent->viewer`) which could hit depth/step limits;
        // `update` has a direct `updater` grant. Direct-grant collection must stop at
        // the TTU in `read` and NOT shortcut `updater` or `deleter`.
        let policy = Policy::new("p1", "test").with_resource(
            Resource::new("users")
                .with_relation(Relation::direct(OWNER_RELATION))
                .with_relation(Relation::direct("parent"))
                .with_relation(Relation::direct("updater"))
                .with_relation(Relation::direct("deleter"))
                .with_relation(Relation::computed(
                    "read",
                    RelationExpression::union(vec![
                        RelationExpression::computed_userset(OWNER_RELATION),
                        RelationExpression::tuple_to_userset("parent", "viewer"),
                    ]),
                ))
                .with_relation(Relation::computed(
                    "update",
                    RelationExpression::computed_userset("updater"),
                ))
                .with_relation(Relation::computed(
                    "delete",
                    RelationExpression::computed_userset("deleter"),
                )),
        );
        let mut lookup = PolicyLookupTable::new();
        lookup.add_policy(&policy);
        let fp = PolicyFastPaths::analyze(&lookup, "p1", "users");
        assert!(fp.owner_first_in_read);
        assert!(fp.owner_grants_read);
        assert!(
            !fp.direct_grant_relations.iter().any(|r| r == "updater"),
            "updater must not be shortcutted when earlier `read` contains a TTU"
        );
        assert!(
            !fp.direct_grant_relations.iter().any(|r| r == "deleter"),
            "deleter must not be shortcutted when earlier `read` contains a TTU"
        );
    }

    #[test]
    fn cycle_in_read_blocks_subsequent_direct_grant_shortcuts() {
        let policy = Policy::new("p1", "test").with_resource(
            Resource::new("users")
                .with_relation(Relation::direct(OWNER_RELATION))
                .with_relation(Relation::direct("updater"))
                .with_relation(Relation::computed(
                    "loop_a",
                    RelationExpression::computed_userset("loop_b"),
                ))
                .with_relation(Relation::computed(
                    "loop_b",
                    RelationExpression::computed_userset("loop_a"),
                ))
                .with_relation(Relation::computed(
                    "read",
                    RelationExpression::union(vec![
                        RelationExpression::computed_userset("loop_a"),
                        RelationExpression::computed_userset(OWNER_RELATION),
                    ]),
                ))
                .with_relation(Relation::computed(
                    "update",
                    RelationExpression::computed_userset("updater"),
                ))
                .with_relation(Relation::computed(
                    "delete",
                    RelationExpression::computed_userset(OWNER_RELATION),
                )),
        );
        let mut lookup = PolicyLookupTable::new();
        lookup.add_policy(&policy);
        let fp = PolicyFastPaths::analyze(&lookup, "p1", "users");
        assert!(!fp.owner_first_in_read);
        assert!(!fp.owner_grants_read);
        assert!(fp.direct_grant_relations.is_empty());
    }

    fn test_did(idx: usize) -> Did {
        const DIDS: [&str; 4] = [
            "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK",
            "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR",
            "did:key:z6MkjchhfUsD6mmvni8mCdXHw216Xrm9bQe2mBH1P5RDjVJG",
            "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH",
        ];
        Did::new(DIDS[idx % DIDS.len()]).unwrap()
    }

    struct XorShift64(u64);
    impl XorShift64 {
        fn next(&mut self) -> u64 {
            let mut x = self.0;
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            self.0 = x;
            x
        }
        fn pick(&mut self, n: usize) -> usize {
            (self.next() as usize) % n
        }
    }

    fn random_expr(rng: &mut XorShift64, depth: usize, rel_pool: &[&str]) -> RelationExpression {
        if depth == 0 {
            return match rng.pick(4) {
                0 => RelationExpression::This,
                1 => RelationExpression::computed_userset(rel_pool[rng.pick(rel_pool.len())]),
                2 => RelationExpression::tuple_to_userset(
                    rel_pool[rng.pick(rel_pool.len())],
                    "member",
                ),
                _ => RelationExpression::FixedTargetUserset {
                    target_resource: "group".to_owned(),
                    target_object_id: "g0".to_owned(),
                    computed_relation: "member".to_owned(),
                },
            };
        }
        match rng.pick(7) {
            0 => RelationExpression::This,
            1 => RelationExpression::computed_userset(rel_pool[rng.pick(rel_pool.len())]),
            2 => {
                let n = 1 + rng.pick(3);
                RelationExpression::Union(
                    (0..n)
                        .map(|_| random_expr(rng, depth - 1, rel_pool))
                        .collect(),
                )
            }
            3 => {
                let n = rng.pick(3); // includes empty Intersection!
                RelationExpression::Intersection(
                    (0..n)
                        .map(|_| random_expr(rng, depth - 1, rel_pool))
                        .collect(),
                )
            }
            4 => RelationExpression::Difference {
                base: Box::new(random_expr(rng, depth - 1, rel_pool)),
                subtract: Box::new(random_expr(rng, depth - 1, rel_pool)),
            },
            5 => RelationExpression::tuple_to_userset(rel_pool[rng.pick(rel_pool.len())], "member"),
            _ => RelationExpression::FixedTargetUserset {
                target_resource: "group".to_owned(),
                target_object_id: "g0".to_owned(),
                computed_relation: "member".to_owned(),
            },
        }
    }

    #[test]
    fn preload_byte_budget_fills_and_falls_back_cleanly() {
        use crate::zanzibar::store::PersistentZanzibarStore;
        use crate::DocumentACP;
        use datastore::BasicTxn;
        use storage::RegolithStore;

        workers::block_on(async {
            let regolith = Arc::new(RegolithStore::in_memory().unwrap());
            let zstore = Arc::new(PersistentZanzibarStore::from_store(regolith.clone()));
            let acp = ZanzibarDocumentACP::new(zstore.clone());

            let policy = ZanzibarDocumentACP::create_default_policy("pol-budget", "users");
            zstore.store_policy(&policy).await.unwrap();
            let alice = test_did(0);
            let bob = test_did(1);

            let mut doc_ids = Vec::new();
            for i in 0..24usize {
                let doc_id =
                    format!("bae-doc-budget-{i:04}-padding-to-make-entry-size-predictable");
                acp.register_doc_object(&alice, "pol-budget", "users", &doc_id, &[])
                    .await
                    .unwrap();
                if i % 4 == 0 {
                    acp.add_actor_relationship(
                        &alice,
                        &bob,
                        "pol-budget",
                        "users",
                        &doc_id,
                        "reader",
                        &[],
                    )
                    .await
                    .unwrap();
                }
                doc_ids.push(doc_id);
            }

            let scope = ReadAccessScope {
                identity: Identity::Authenticated(bob.clone()),
                policy_id: "pol-budget".to_owned(),
                resource_name: "users".to_owned(),
                collection_id: "col-budget".to_owned(),
                is_branchable: false,
                dac_bypass: false,
                strict: true,
                read_only: true,
                full_scan_hint: true,
            };

            let candidates: Vec<AccessCandidate<'_>> = doc_ids
                .iter()
                .enumerate()
                .map(|(i, id)| AccessCandidate {
                    short_id: i as u64,
                    doc_id: Some(id.as_str()),
                })
                .collect();

            // 1. Generous byte budget: preload succeeds and tracks allocated bytes.
            let txn1 = BasicTxn::new(regolith.as_ref(), 1, true).await.unwrap();
            let mut generous = ZanzibarReadSession::new(&acp, scope.clone(), Some(txn1.acpstore()))
                .with_max_preload_bytes(1024 * 1024);
            let plan1 = generous.plan().await.unwrap();
            assert!(matches!(plan1, AccessPlan::FilterPages));
            assert!(!generous.preload_fell_back());
            assert!(generous.preloaded_bytes().is_some_and(|b| b > 0));
            let mut mask1 = vec![0u64; words_for(candidates.len())];
            generous
                .evaluate_mask(&candidates, &mut mask1)
                .await
                .unwrap();
            drop(generous);
            let _ = txn1.discard();

            // 2. Tiny byte budget (128 bytes): preload exceeds cap, falls back to per-doc,
            //    and produces the exact same bitmask!
            let txn2 = BasicTxn::new(regolith.as_ref(), 2, true).await.unwrap();
            let mut tight = ZanzibarReadSession::new(&acp, scope, Some(txn2.acpstore()))
                .with_max_preload_bytes(128);
            let plan2 = tight.plan().await.unwrap();
            assert!(matches!(plan2, AccessPlan::FilterPages));
            assert!(tight.preload_fell_back());
            assert!(tight.preloaded_bytes().is_none());
            let mut mask2 = vec![0u64; words_for(candidates.len())];
            tight.evaluate_mask(&candidates, &mut mask2).await.unwrap();
            drop(tight);
            let _ = txn2.discard();

            assert_eq!(mask1, mask2);
            for i in 0..doc_ids.len() {
                assert_eq!(acp_contract::get_bit(&mask1, i), i % 4 == 0);
            }
        })
        .unwrap();
    }

    #[test]
    fn differential_randomized_policies_and_tuples_match_check_doc_access() {
        use crate::zanzibar::store::PersistentZanzibarStore;
        use crate::DocumentACP;
        use datastore::BasicTxn;
        use storage::RegolithStore;
        use zanzibar::types::Relationship;

        workers::block_on(async {
            let mut rng = XorShift64(0x5A6A_5A6A_C0DE_BEEF);
            let rel_pool = ["owner", "reader", "updater", "deleter", "parent", "aux"];

            for case_idx in 0..48usize {
                let regolith = Arc::new(RegolithStore::in_memory().unwrap());
                let zstore = Arc::new(PersistentZanzibarStore::from_store(regolith.clone()));
                let acp = ZanzibarDocumentACP::new(zstore.clone());
                let policy_id = format!("pol-diff-{case_idx}");

                let owner_expr = if rng.pick(8) == 0 {
                    // Occasionally make `owner` non-`This` to exercise analyzer opt-out.
                    RelationExpression::union(vec![
                        RelationExpression::This,
                        RelationExpression::computed_userset("aux"),
                    ])
                } else {
                    RelationExpression::This
                };

                let policy = Policy::new(&policy_id, "diff")
                    .with_resource(
                        Resource::new("group")
                            .with_relation(Relation::direct("member")),
                    )
                    .with_resource(
                        Resource::new("users")
                            .with_relation(Relation::computed(OWNER_RELATION, owner_expr))
                            .with_relation(Relation::direct("reader"))
                            .with_relation(Relation::direct("updater"))
                            .with_relation(Relation::direct("deleter"))
                            .with_relation(Relation::direct("parent"))
                            .with_relation(Relation::computed(
                                "aux",
                                random_expr(&mut rng, 1, &rel_pool),
                            ))
                            .with_relation(Relation::computed(
                                "read",
                                random_expr(&mut rng, 2, &rel_pool),
                            ))
                            .with_relation(Relation::computed(
                                "update",
                                random_expr(&mut rng, 1, &rel_pool),
                            ))
                            .with_relation(Relation::computed(
                                "delete",
                                random_expr(&mut rng, 1, &rel_pool),
                            )),
                    );
                zstore.store_policy(&policy).await.unwrap();

                // Seed group membership for FixedTargetUserset and TTU tests.
                if rng.pick(2) == 0 {
                    let member = test_did(rng.pick(4));
                    zstore
                        .store_relationship(
                            &policy_id,
                            &Relationship::with_entity("group", "g0", "member", member),
                        )
                        .await
                        .unwrap();
                }

                let mut doc_ids = Vec::new();
                for d in 0..10usize {
                    let doc_id = format!("d-{case_idx}-{d}");
                    doc_ids.push(doc_id.clone());
                    // Leave ~20% unregistered (public).
                    if rng.pick(5) == 0 {
                        continue;
                    }
                    let owner = test_did(rng.pick(3));
                    zstore
                        .store_relationship(
                            &policy_id,
                            &Relationship::with_entity("users", &doc_id, OWNER_RELATION, owner),
                        )
                        .await
                        .unwrap();
                    let extra_tuples = rng.pick(4);
                    for _ in 0..extra_tuples {
                        let rel = match rng.pick(4) {
                            0 => "reader",
                            1 => "updater",
                            2 => "deleter",
                            _ => "parent",
                        };
                        let subj = match rng.pick(5) {
                            0 => Subject::Wildcard,
                            1 => Subject::entity_set("group", "g0", "member"),
                            _ => Subject::Entity(test_did(rng.pick(4))),
                        };
                        zstore
                            .store_relationship(
                                &policy_id,
                                &Relationship::new("users", &doc_id, rel, subj),
                            )
                            .await
                            .unwrap();
                    }
                }

                let callers = [
                    Identity::Authenticated(test_did(0)),
                    Identity::Authenticated(test_did(1)),
                    Identity::Authenticated(test_did(3)),
                    Identity::Anonymous,
                ];
                for caller in &callers {
                    // Ground truth from ordinary `ZanzibarDocumentACP::check_doc_access`.
                    let mut expected: Vec<std::result::Result<bool, ()>> =
                        Vec::with_capacity(doc_ids.len());
                    for doc_id in &doc_ids {
                        let res = acp
                            .check_doc_access(
                                caller,
                                DocumentPermission::Read,
                                &policy_id,
                                "users",
                                doc_id,
                            )
                            .await
                            .map_err(|_| ());
                        expected.push(res);
                    }

                    // Compare across all 3 session modes:
                    // (read_only=true, full_scan=false), (read_only=true, full_scan=true),
                    // and (read_only=false, full_scan=false).
                    for (read_only, full_scan_hint) in
                        [(true, false), (true, true), (false, false)]
                    {
                        let scope = ReadAccessScope {
                            identity: caller.clone(),
                            policy_id: policy_id.clone(),
                            resource_name: "users".to_owned(),
                            collection_id: "col-diff".to_owned(),
                            is_branchable: false,
                            dac_bypass: false,
                            strict: true,
                            read_only,
                            full_scan_hint,
                        };
                        let txn = BasicTxn::new(regolith.as_ref(), (case_idx as u64) + 1, read_only)
                            .await
                            .unwrap();
                        let mut session = ZanzibarReadSession::new(&acp, scope, Some(txn.acpstore()));
                        let plan = session.plan().await.unwrap();
                        for (idx, doc_id) in doc_ids.iter().enumerate() {
                            let actual = match &plan {
                                AccessPlan::AllowAll => Ok(true),
                                AccessPlan::DenyAll => Ok(false),
                                AccessPlan::FilterPages => {
                                    let mut word = [0u64; 1];
                                    session
                                        .evaluate_mask(
                                            &[AccessCandidate {
                                                short_id: idx as u64,
                                                doc_id: Some(doc_id.as_str()),
                                            }],
                                            &mut word,
                                        )
                                        .await
                                        .map(|()| acp_contract::get_bit(&word, 0))
                                        .map_err(|_| ())
                                }
                                _ => unreachable!(),
                            };
                            assert_eq!(
                                actual, expected[idx],
                                "differential mismatch case={case_idx} doc={doc_id} caller={caller} read_only={read_only} full_scan={full_scan_hint}"
                            );
                        }
                        drop(session);
                        let _ = txn.discard();
                    }
                }
            }
        })
        .unwrap();
    }

    #[test]
    fn direct_read_session_fails_closed_when_transactional_acp_cannot_bind() {
        use crate::read_access::{open_read_session, DirectReadSession};
        use crate::zanzibar::store::PersistentZanzibarStore;
        use crate::DocumentACP;
        use datastore::BasicTxn;
        use storage::RegolithStore;

        /// Transactional `DocumentACP` wrapper whose `bind_read_transaction` /
        /// `bind_transaction` always returns `None` (refuses to bind).
        struct UnbindableTxnAcp;

        #[async_trait]
        impl DocumentACP for UnbindableTxnAcp {
            fn supports_transactions(&self) -> bool {
                true
            }
            async fn register_doc_object(
                &self,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &[crate::DerivedRelationship],
            ) -> crate::Result<()> {
                Ok(())
            }
            async fn is_doc_registered(&self, _: &str, _: &str, _: &str) -> crate::Result<bool> {
                Ok(false)
            }
            async fn unregister_doc_object(&self, _: &str, _: &str, _: &str) -> crate::Result<()> {
                Ok(())
            }
            async fn check_doc_access(
                &self,
                _: &Identity,
                _: DocumentPermission,
                _: &str,
                _: &str,
                _: &str,
            ) -> crate::Result<bool> {
                Ok(false)
            }
            async fn add_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(false)
            }
            async fn delete_actor_relationship(
                &self,
                _: &Did,
                _: &Did,
                _: &str,
                _: &str,
                _: &str,
                _: &str,
                _: &[String],
            ) -> crate::Result<bool> {
                Ok(false)
            }
        }

        workers::block_on(async {
            let regolith = Arc::new(RegolithStore::in_memory().unwrap());
            let zstore = Arc::new(PersistentZanzibarStore::from_store(regolith.clone()));
            let zanzibar_acp: Arc<dyn DocumentACP> = Arc::new(ZanzibarDocumentACP::new(zstore));
            let scope = ReadAccessScope {
                identity: Identity::Anonymous,
                policy_id: "p1".to_owned(),
                resource_name: "users".to_owned(),
                collection_id: "c1".to_owned(),
                is_branchable: false,
                dac_bypass: false,
                strict: false,
                read_only: true,
                full_scan_hint: false,
            };

            // 1. Transactional ZanzibarDocumentACP without `acpstore` must fail closed (`None`).
            assert!(open_read_session(zanzibar_acp.clone(), scope.clone(), None).is_none());

            // 2. Transactional ACP whose `bind_read_transaction`/`bind_transaction` returns `None`
            //    must fail closed even when `acpstore` is provided.
            let unbindable: Arc<dyn DocumentACP> = Arc::new(UnbindableTxnAcp);
            let txn = BasicTxn::new(regolith.as_ref(), 1, true).await.unwrap();
            assert!(DirectReadSession::try_new(
                unbindable.clone(),
                scope.clone(),
                Some(txn.acpstore())
            )
            .is_none());
            assert!(open_read_session(unbindable, scope, Some(txn.acpstore())).is_none());
            let _ = txn.discard();
        })
        .unwrap();
    }
}
