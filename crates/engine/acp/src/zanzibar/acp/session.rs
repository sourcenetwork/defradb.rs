//! Per-query bitmask [`acp_contract::ReadAccessSession`] for [`ZanzibarDocumentACP`].
//!
//! Binds once to the scan's unvalidated transaction snapshot (`acpstore`), loads
//! the policy once, shares a single [`zanzibar::CheckSession`] across every page
//! of the query, and memoizes branchable collection fallback decisions.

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

/// Collect direct relation names whose stored tuple on the object unconditionally
/// grants `expr` (following only `This`, `ComputedUserset`, and `Union` arms).
fn collect_direct_grant_relations(
    lookup: &PolicyLookupTable,
    policy_id: &str,
    resource: &str,
    current_rel: &str,
    expr: &RelationExpression,
    visited: &mut RapidHashSet<String>,
    out: &mut RapidHashSet<String>,
) {
    match expr {
        RelationExpression::This => {
            out.insert(current_rel.to_owned());
        }
        RelationExpression::ComputedUserset { relation } => {
            if !visited.insert(relation.clone()) {
                return;
            }
            if let Ok(sub) = lookup.get_expression(policy_id, resource, relation) {
                collect_direct_grant_relations(
                    lookup, policy_id, resource, relation, sub, visited, out,
                );
            }
        }
        RelationExpression::Union(arms) => {
            for arm in arms {
                collect_direct_grant_relations(
                    lookup,
                    policy_id,
                    resource,
                    current_rel,
                    arm,
                    visited,
                    out,
                );
            }
        }
        _ => {}
    }
}

/// Returns `true` if `expr` can ONLY evaluate to `false` when the object has no tuples other than
/// `owner` (and the subject does not match `owner`). Any `FixedTargetUserset`, `Difference`, or
/// `owner->...` tuple-to-userset arrow could still grant without non-owner tuples, so returns `false`.
fn expr_denies_without_non_owner_tuples(
    lookup: &PolicyLookupTable,
    policy_id: &str,
    resource: &str,
    expr: &RelationExpression,
    visited: &mut RapidHashSet<String>,
) -> bool {
    match expr {
        RelationExpression::This => true,
        RelationExpression::ComputedUserset { relation } => {
            if relation == OWNER_RELATION {
                return true;
            }
            if !visited.insert(relation.clone()) {
                return true;
            }
            lookup
                .get_expression(policy_id, resource, relation)
                .is_ok_and(|sub| {
                    expr_denies_without_non_owner_tuples(lookup, policy_id, resource, sub, visited)
                })
        }
        RelationExpression::TupleToUserset { tuple_relation, .. } => {
            tuple_relation != OWNER_RELATION
        }
        RelationExpression::Union(arms) => arms.iter().all(|arm| {
            expr_denies_without_non_owner_tuples(lookup, policy_id, resource, arm, visited)
        }),
        RelationExpression::Intersection(arms) => {
            !arms.is_empty()
                && arms.iter().all(|arm| {
                    expr_denies_without_non_owner_tuples(lookup, policy_id, resource, arm, visited)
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
    owner_grants_read: bool,
    unshared_denies_read: bool,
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
        let mut all_present = true;
        let mut direct_set = RapidHashSet::new();
        let mut unshared_denies = true;
        for rel in READ_RELATIONS {
            let Ok(expr) = lookup.get_expression(policy_id, resource, rel) else {
                all_present = false;
                break;
            };
            let mut visited = RapidHashSet::new();
            visited.insert(rel.to_owned());
            collect_direct_grant_relations(
                lookup,
                policy_id,
                resource,
                rel,
                expr,
                &mut visited,
                &mut direct_set,
            );
            let mut visited_deny = RapidHashSet::new();
            if !expr_denies_without_non_owner_tuples(
                lookup,
                policy_id,
                resource,
                expr,
                &mut visited_deny,
            ) {
                unshared_denies = false;
            }
        }
        if !all_present {
            return Self::default();
        }
        let owner_grants_read = direct_set.remove(OWNER_RELATION);
        let direct_grant_relations = direct_set.into_iter().collect();
        Self {
            owner_grants_read,
            unshared_denies_read: unshared_denies,
            direct_grant_relations,
        }
    }
}

/// Maximum number of denied/complex document IDs cached by a single-pass full-scan
/// visibility preload (handles up to 1M+ docs at 50% visibility in bounded transient
/// per-query memory before falling back to per-document checks).
const MAX_PRELOAD_VISIBILITY_DOCS: usize = 600_000;

struct PreloadedVisibility {
    denied: RapidHashSet<String>,
    complex: RapidHashSet<String>,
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
    /// Snapshot-bound evaluator cache (only populated when `tx_store.is_some()`).
    check_session: Option<zanzibar::CheckSession>,
    /// Parsed engine for non-transactional live-store fallbacks (creates a fresh
    /// `CheckSession` per object so revocations are never masked by cross-row cache).
    live_engine: Option<zanzibar::PermissionEngine>,
    fast_paths: Option<PolicyFastPaths>,
    policy_load_failed: bool,
    preloaded: Option<PreloadedVisibility>,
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
            check_session: None,
            live_engine: None,
            fast_paths: None,
            policy_load_failed: false,
            preloaded: None,
            branchable_collection_allowed: None,
        }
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
        if self.tx_store.is_some() {
            self.check_session = Some(engine.session());
        } else {
            self.live_engine = Some(engine);
        }
        self.fast_paths = Some(fp);
        Ok(())
    }

    async fn evaluate_with_engine(&mut self, object_id: &str) -> crate::Result<bool> {
        let policy_id = self.scope.policy_id.clone();
        let resource_name = self.scope.resource_name.clone();
        let subject = self.subject.clone();
        self.ensure_policy_loaded().await?;
        if let Some(session) = self.check_session.as_mut() {
            return session
                .check_any(
                    &policy_id,
                    &resource_name,
                    object_id,
                    READ_RELATIONS,
                    &subject,
                )
                .await
                .map_err(crate::Error::from);
        }
        // Non-transactional fallback over a live mutable store: build a fresh
        // CheckSession per object so concurrent revocations are never masked.
        let mut fresh = self
            .live_engine
            .as_ref()
            .expect("live engine initialized")
            .session();
        fresh
            .check_any(
                &policy_id,
                &resource_name,
                object_id,
                READ_RELATIONS,
                &subject,
            )
            .await
            .map_err(crate::Error::from)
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
            // 1. O(1) point owner check before any prefix scan: in read-write
            // transactions this also avoids over-validating unrelated reader/updater
            // tuples when the actor owns even the very first registered document.
            let try_owner_point_check = self.actor_hash.is_some()
                && self
                    .fast_paths
                    .as_ref()
                    .is_none_or(|fp| fp.owner_grants_read);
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
                            .owner_grants_read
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
            if fp.owner_grants_read {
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
                        MAX_PRELOAD_VISIBILITY_DOCS,
                        || async move {
                            let engine = acp_ref
                                .ensure_policy(policy_id, resource_name)
                                .await
                                .map_err(|e| {
                                    zanzibar::error::Error::Serialization(e.to_string())
                                })?;
                            let session = engine.session();
                            let fp = PolicyFastPaths::analyze(
                                session.lookup(),
                                policy_id,
                                resource_name,
                            );
                            let owner_grants = fp.owner_grants_read;
                            let unshared_denies = fp.unshared_denies_read;
                            let direct_rels = fp.direct_grant_relations.clone();
                            Ok(((session, fp), owner_grants, unshared_denies, direct_rels))
                        },
                    )
                    .await;
                match scan_res {
                    Ok(Some(None)) => {
                        // Zero registered tuples under this policy/resource: every doc is public!
                        return Ok(AccessPlan::AllowAll);
                    }
                    Ok(Some(Some(((session, fp), denied, complex)))) => {
                        self.check_session = Some(session);
                        self.fast_paths = Some(fp);
                        if denied.is_empty() && complex.is_empty() {
                            return Ok(AccessPlan::AllowAll);
                        }
                        self.preloaded = Some(PreloadedVisibility { denied, complex });
                        return Ok(AccessPlan::FilterPages);
                    }
                    Ok(None) => {
                        // Exceeded preload cap; fall back to bounded per-document checks.
                    }
                    Err(err) if self.scope.strict => {
                        return Err(ReadAccessError::Unavailable {
                            retryable: false,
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
}
