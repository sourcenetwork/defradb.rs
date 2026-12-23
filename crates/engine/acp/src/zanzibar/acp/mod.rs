//! Zanzibar-based DocumentACP implementation.

mod create_gate;
mod document_acp;
mod transfer;

use crate::policy_cache::PolicyCache;
use std::sync::Arc;

use identity::Did;
use zanzibar::expression::RelationExpression;
use zanzibar::store::ZanzibarStore;
use zanzibar::types::{Policy, Relation, Resource};

use crate::error::{Error, Result};
use crate::permission::DocumentPermission;

pub const OWNER_RELATION: &str = "owner";
pub const READER_RELATION: &str = "reader";
pub const UPDATER_RELATION: &str = "updater";
pub const DELETER_RELATION: &str = "deleter";
pub const ADMIN_RELATION: &str = "admin";

pub struct ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    store: Arc<S>,
    engine: PolicyCache<S>,
    /// The compiled models acp.rs's evaluator checks documents under.
    models: Arc<crate::acp_view::Models>,
}

impl<S> ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    pub fn new(store: Arc<S>) -> Self {
        Self {
            store: store.clone(),
            engine: PolicyCache::new(store),
            models: Arc::default(),
        }
    }

    /// An ACP over `store` (a transaction or a scope) that shares this one's
    /// policy snapshot, so a policy is read and parsed once per process.
    fn scoped<T>(&self, store: Arc<T>) -> ZanzibarDocumentACP<T>
    where
        T: ZanzibarStore + ?Sized + 'static,
    {
        ZanzibarDocumentACP {
            engine: self.engine.sharing(store.clone()),
            store,
            models: self.models.clone(),
        }
    }

    /// Whether `actor` holds `permission` on `doc_id`, decided by acp.rs's
    /// evaluator over the view of the policy's relationship log: `None` when
    /// the object is in no such view (a store that keeps no log, or an object
    /// the log does not create), so the caller decides as before.
    async fn acp_holds(
        &self,
        actor: &acp_rs::domain::Actor,
        permission: &str,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<bool>> {
        let Some(view) = self.store.as_any().and_then(|store| {
            store.downcast_ref::<crate::zanzibar::store::TransactionZanzibarStore>()
        }) else {
            return Ok(None);
        };
        let Some(collection) = view
            .object_collection(policy_id, resource_name, doc_id)
            .await?
        else {
            return Ok(None);
        };
        let compiled = self
            .models
            .for_collection(view, policy_id, &collection)
            .await?
            .ok_or_else(|| {
                Error::InvalidPolicy(format!(
                    "the access view of policy {policy_id} names no model for collection {collection}"
                ))
            })?;
        let object = acp_rs::domain::Object::new(resource_name, doc_id);
        crate::acp_view::holds(
            view,
            policy_id,
            &compiled,
            crate::acp_view::LIMITS,
            &object,
            permission,
            actor,
        )
        .await
        .map(Some)
    }

    pub fn create_default_policy(policy_id: &str, resource_name: &str) -> Policy {
        Policy::new(policy_id, format!("Policy for {}", resource_name)).with_resource(
            Resource::new(resource_name)
                .with_relation(Relation::direct(OWNER_RELATION))
                .with_relation(
                    Relation::computed(
                        ADMIN_RELATION,
                        RelationExpression::union(vec![
                            RelationExpression::this(),
                            RelationExpression::computed_userset(OWNER_RELATION),
                        ]),
                    )
                    .with_manages(vec![
                        READER_RELATION,
                        UPDATER_RELATION,
                        DELETER_RELATION,
                    ]),
                )
                .with_relation(Relation::direct(READER_RELATION))
                .with_relation(Relation::direct(UPDATER_RELATION))
                .with_relation(Relation::direct(DELETER_RELATION))
                .with_relation(Relation::computed(
                    "read",
                    RelationExpression::union(vec![
                        RelationExpression::computed_userset(OWNER_RELATION),
                        RelationExpression::computed_userset(ADMIN_RELATION),
                        RelationExpression::computed_userset(READER_RELATION),
                        RelationExpression::computed_userset(UPDATER_RELATION),
                        RelationExpression::computed_userset(DELETER_RELATION),
                    ]),
                ))
                .with_relation(Relation::computed(
                    "update",
                    RelationExpression::union(vec![
                        RelationExpression::computed_userset(OWNER_RELATION),
                        RelationExpression::computed_userset(ADMIN_RELATION),
                        RelationExpression::computed_userset(UPDATER_RELATION),
                    ]),
                ))
                .with_relation(Relation::computed(
                    "delete",
                    RelationExpression::union(vec![
                        RelationExpression::computed_userset(OWNER_RELATION),
                        RelationExpression::computed_userset(ADMIN_RELATION),
                        RelationExpression::computed_userset(DELETER_RELATION),
                    ]),
                )),
        )
    }

    /// An engine holding `policy_id`. A committed policy is published to the
    /// shared snapshot (a policy ID never changes its body); a policy only
    /// this transaction wrote, or the default for a missing one, is used for
    /// this decision and published nowhere.
    async fn ensure_policy(
        &self,
        policy_id: &str,
        resource_name: &str,
    ) -> Result<zanzibar::PermissionEngine<S>> {
        loop {
            let before = self.engine.snapshot();
            if before.lookup.has_policy(policy_id) {
                return Ok(before);
            }
            let Some(policy) = self.engine.committed_policy(policy_id).await? else {
                let policy = self
                    .store
                    .get_policy(policy_id)
                    .await?
                    .unwrap_or_else(|| Self::create_default_policy(policy_id, resource_name));
                let mut local = before;
                local.add_policy(&policy);
                return Ok(local);
            };
            let mut next = before.clone();
            next.add_policy(&policy);
            if self.engine.publish_if_current(&before, next.clone()) {
                return Ok(next);
            }
        }
    }

    /// The engine a check on `doc_id` reads: under a log-backed policy, the
    /// body of the revision in force for the object's collection; otherwise
    /// the one body the policy has.
    async fn engine_for(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<zanzibar::PermissionEngine<S>> {
        if let Some(revision) = self
            .store
            .object_revision(policy_id, resource_name, doc_id)
            .await?
        {
            let store = self.store.clone();
            let wanted = revision.clone();
            let engine = self
                .engine
                .revision_engine(policy_id, &revision, || async move {
                    store.revision_policy(policy_id, &wanted).await
                })
                .await?;
            if let Some(engine) = engine {
                return Ok(engine);
            }
        }
        self.ensure_policy(policy_id, resource_name).await
    }

    /// The policy body a change or check on `doc_id` reads, chosen as
    /// [`Self::engine_for`] chooses it.
    async fn policy_for(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<Policy>> {
        if let Some(revision) = self
            .store
            .object_revision(policy_id, resource_name, doc_id)
            .await?
        {
            if let Some(policy) = self.store.revision_policy(policy_id, &revision).await? {
                return Ok(Some(policy));
            }
        }
        Ok(self.store.get_policy(policy_id).await?)
    }

    async fn is_owner(
        &self,
        subject: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        Ok(self
            .store
            .check_permission_direct(policy_id, resource_name, doc_id, OWNER_RELATION, subject)
            .await?)
    }

    async fn check_manage_relation(
        &self,
        subject: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        target_relation: &str,
        operation: &str,
    ) -> Result<()> {
        if self
            .is_owner(subject, policy_id, resource_name, doc_id)
            .await?
        {
            return Ok(());
        }

        let policy = match self.policy_for(policy_id, resource_name, doc_id).await? {
            Some(p) => p,
            None => {
                return Err(Error::NotOwner {
                    operation: format!("{} actor relationship", operation),
                });
            }
        };

        let managers = policy.get_managers_for_relation(resource_name, target_relation);
        let has_managers = !managers.is_empty();
        // The policy and relationship reads must come from this same scoped
        // store, including every nested userset visited during evaluation.
        let mut engine = self.engine.snapshot();
        engine.add_policy(&policy);

        for manager_relation in managers {
            let has_manager = engine
                .check(policy_id, resource_name, doc_id, manager_relation, subject)
                .await?;

            if has_manager {
                tracing::debug!(
                    target: "acp::audit",
                    event = "manager_authorized",
                    subject = %subject,
                    manager_relation = %manager_relation,
                    target_relation = %target_relation,
                    collection = %resource_name,
                    doc_id = %doc_id,
                    "Subject authorized via manager relation"
                );
                return Ok(());
            }
        }

        if has_managers {
            Err(Error::NotManager {
                operation: format!("{} relationship", operation),
            })
        } else {
            Err(Error::NotOwner {
                operation: format!("{} actor relationship", operation),
            })
        }
    }

    /// The checks of an add, in order: the relation, the requestor's
    /// authority over it, the subject against the relation's types. The
    /// tuple to store, or `None` when it is stored already.
    async fn decide_add(
        &self,
        requestor: &Did,
        target: zanzibar::types::Subject,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
    ) -> Result<Option<zanzibar::types::Relationship>> {
        self.ensure_policy(policy_id, resource_name).await?;
        if relation == OWNER_RELATION {
            return Err(Error::InvalidRelation(
                "cannot add owner relation".to_string(),
            ));
        }
        self.check_manage_relation(
            requestor,
            policy_id,
            resource_name,
            doc_id,
            relation,
            "create",
        )
        .await?;
        // Soundness floor: a declared relation's subject must satisfy its
        // `types:` (and any cross-object reference must point at a declared
        // resource) before it is stored. Undeclared relations are still
        // accepted: relation-vs-policy validation is an adapter-layer concern
        // in Go, and an undeclared relation carries no type contract.
        let rel = zanzibar::types::Relationship::new(resource_name, doc_id, relation, target);
        let policy = self
            .policy_for(policy_id, resource_name, doc_id)
            .await?
            .ok_or_else(|| Error::InvalidPolicy(format!("policy '{}' not found", policy_id)))?;
        if policy.get_relation(resource_name, relation).is_some() {
            rel.validate(&policy)?;
        }
        let has = self
            .store
            .has_relationship(policy_id, resource_name, doc_id, relation, &rel.subject)
            .await?;
        Ok((!has).then_some(rel))
    }

    /// The checks of a delete, in order: the relation and the requestor's
    /// authority over it. A revoke only removes an edge, so its subject is
    /// not checked against the relation's types. The tuple to remove.
    async fn decide_delete(
        &self,
        requestor: &Did,
        target: zanzibar::types::Subject,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
    ) -> Result<zanzibar::types::Relationship> {
        self.ensure_policy(policy_id, resource_name).await?;
        if relation == OWNER_RELATION {
            return Err(Error::InvalidRelation(
                "cannot delete owner relation".to_string(),
            ));
        }
        self.check_manage_relation(
            requestor,
            policy_id,
            resource_name,
            doc_id,
            relation,
            "delete",
        )
        .await?;
        Ok(zanzibar::types::Relationship::new(
            resource_name,
            doc_id,
            relation,
            target,
        ))
    }

    /// The zanzibar engine's decision for an object no log's view holds: a
    /// policy whose store keeps no relationship log.
    async fn zanzibar_doc_access(
        &self,
        subject: &Did,
        permission: DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        let engine = self.engine_for(policy_id, resource_name, doc_id).await?;
        if permission != DocumentPermission::Read {
            let relation = Self::permission_to_relation(permission);
            return Ok(engine
                .check(policy_id, resource_name, doc_id, relation, subject)
                .await?);
        }
        // Read access is granted if the caller has any of the implies-read
        // permissions — matches Go's ImplyDocumentReadPerm.
        for perm in DocumentPermission::implies_read_permissions() {
            if engine
                .check(policy_id, resource_name, doc_id, perm.as_str(), subject)
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn permission_to_relation(permission: DocumentPermission) -> &'static str {
        match permission {
            DocumentPermission::Read => "read",
            DocumentPermission::Update => "update",
            DocumentPermission::Delete => "delete",
        }
    }

    pub async fn invalidate_policy_cache(&self, policy_id: &str) {
        self.engine.edit(|engine| engine.remove_policy(policy_id));
    }

    pub async fn reload_policy(&self, policy_id: &str) -> Result<()> {
        loop {
            let before = self.engine.snapshot();
            let policy = self.store.get_policy(policy_id).await?;
            let mut next = before.clone();
            next.remove_policy(policy_id);
            if let Some(policy) = &policy {
                next.add_policy(policy);
            }
            if self.engine.publish_if_current(&before, next) {
                return Ok(());
            }
        }
    }

    pub async fn clear_policy_cache(&self) {
        self.engine.edit(|engine| engine.clear_cache());
    }
}
