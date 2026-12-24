//! DocumentACP for ZanzibarDocumentACP: reads only, over the view of the
//! policy's relationship log.

use acp_rs::domain::{Object, Relationship as Grant, Subject};
use async_trait::async_trait;

use identity::Did;
use zanzibar::store::ZanzibarStore;
use zanzibar::types::Subject as TupleSubject;

use super::{resource, ZanzibarDocumentACP, OWNER_RELATION};
use crate::acp_view::{self, document};
use crate::dac::{DocumentACP, DocumentRelationship};
use crate::error::{Error, Result};
use crate::identity::Identity;
use crate::permission::DocumentPermission;

impl<S> ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    /// Whether `actor` holds `permission` on the object, by acp.rs's
    /// evaluator; `None` for an object no create in the log names.
    async fn holds(
        &self,
        actor: &acp_rs::domain::Actor,
        permission: &str,
        policy_id: &str,
        object: &Object,
    ) -> Result<Option<bool>> {
        let Some((_, compiled)) = self.model(policy_id, object).await? else {
            return Ok(None);
        };
        acp_view::holds(
            self.view()?,
            policy_id,
            &compiled,
            acp_view::LIMITS,
            object,
            permission,
            actor,
        )
        .await
        .map(Some)
    }

    /// The checks a relationship change runs before the log judges it, in
    /// Go's order: the `owner` relation, the requestor's authority over the
    /// relation (a delete of a relationship naming the requestor itself needs
    /// none), and for an add the subject against the relation's types.
    async fn authorize_change(
        &self,
        requestor: &Did,
        subject: &Subject,
        policy_id: &str,
        object: &Object,
        relation: &str,
        delete: bool,
    ) -> Result<()> {
        let operation = if delete { "delete" } else { "create" };
        if relation == OWNER_RELATION {
            return Err(Error::InvalidRelation(format!(
                "cannot {} owner relation",
                if delete { "delete" } else { "add" }
            )));
        }
        let not_owner = || Error::NotOwner {
            operation: format!("{operation} actor relationship"),
        };
        let Some((_, compiled)) = self.model(policy_id, object).await? else {
            return Err(not_owner());
        };
        let view = self.view()?;
        let resource = resource(&compiled, object.resource.as_str())?;
        let declared = resource
            .relations
            .iter()
            .find(|declared| declared.name.as_str() == relation);
        let managed = resource
            .management
            .iter()
            .find(|rule| rule.relation.as_str() == relation)
            .is_some_and(|rule| {
                rule.managers
                    .iter()
                    .any(|manager| manager.as_str() != OWNER_RELATION)
            });
        let actor = acp_view::actor(requestor)?;
        // A subject may always delete a relationship naming itself
        // (`defra.acp.relationship_collection.leave`); the log judges it by
        // the same rule.
        if delete
            && declared.is_some()
            && matches!(subject, Subject::Actor(target) if *target == actor)
        {
            return Ok(());
        }
        let owner = acp_view::holds(
            view,
            policy_id,
            &compiled,
            acp_view::LIMITS,
            object,
            OWNER_RELATION,
            &actor,
        )
        .await?;
        if !owner {
            if declared.is_none() || !managed {
                return Err(not_owner());
            }
            if !acp_view::manages(view, policy_id, &compiled, object, relation, &actor).await? {
                return Err(Error::NotManager {
                    operation: format!("{operation} relationship"),
                });
            }
        }
        if !delete && declared.is_some() {
            let grant = Grant::new(object.clone(), relation, subject.clone());
            acp_rs::policy::validate_relationship(&compiled.policy, &compiled.model, &grant)
                .map_err(|error| Error::SubjectRestrictionViolation {
                    message: format!(
                        "relation '{relation}' on resource '{}': {error}",
                        object.resource
                    ),
                })?;
        }
        Ok(())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<S> DocumentACP for ZanzibarDocumentACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    fn supports_transactions(&self) -> bool {
        self.store.supports_transactions()
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn bind_transaction(
        &self,
        view: datastore::NamespaceView,
    ) -> Option<std::sync::Arc<dyn DocumentACP>> {
        if !self.supports_transactions() {
            return None;
        }
        Some(std::sync::Arc::new(self.scoped(std::sync::Arc::new(
            crate::zanzibar::store::TransactionZanzibarStore::new(view),
        ))))
    }

    #[cfg_attr(target_arch = "wasm32", allow(clippy::arc_with_non_send_sync))]
    fn bind_read_transaction(
        &self,
        view: datastore::NamespaceView,
    ) -> Option<std::sync::Arc<dyn DocumentACP>> {
        if !self.supports_transactions() {
            return None;
        }
        Some(std::sync::Arc::new(self.scoped(std::sync::Arc::new(
            crate::zanzibar::store::TransactionZanzibarStore::new_unvalidated(view),
        ))))
    }

    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .is_doc_registered(policy_id, resource_name, doc_id)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        let object = Object::new(resource_name, doc_id);
        Ok(document::home(self.view()?, policy_id, &object)
            .await?
            .is_some())
    }

    async fn logs_objects(&self, policy_id: &str) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self.scoped(scope.store()).logs_objects(policy_id).await?;
            scope.commit().await?;
            return Ok(result);
        }
        document::logs_objects(self.view()?, policy_id).await
    }

    async fn get_doc_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<Did>> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .get_doc_owner(policy_id, resource_name, doc_id)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        document::owner(self.view()?, policy_id, &Object::new(resource_name, doc_id)).await
    }

    async fn check_doc_access(
        &self,
        identity: &Identity,
        permission: DocumentPermission,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .check_doc_access(identity, permission, policy_id, resource_name, doc_id)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        let object = Object::new(resource_name, doc_id);
        // An object the log does not know yet is nobody's (`holds` answers
        // `None`), and so is one under a policy this node holds no view of.
        let granted = self
            .holds(
                &acp_view::caller(identity)?,
                permission.as_str(),
                policy_id,
                &object,
            )
            .await?
            .unwrap_or_default();
        tracing::debug!(
            target: "acp::audit",
            event = if granted { "permission_granted" } else { "permission_denied" },
            permission = ?permission,
            collection = %resource_name,
            doc_id = %doc_id,
            "document permission decided"
        );
        Ok(granted)
    }

    async fn list_relationships(
        &self,
        requestor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Vec<DocumentRelationship>> {
        let refused = || Error::NotManager {
            operation: "list relationships".into(),
        };
        if requestor.is_wildcard() {
            return Err(refused());
        }
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .list_relationships(requestor, policy_id, resource_name, doc_id)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        let object = Object::new(resource_name, doc_id);
        let Some((_, compiled)) = self.model(policy_id, &object).await? else {
            return Err(refused());
        };
        let view = self.view()?;
        let resource = resource(&compiled, resource_name)?;
        let actor = acp_view::actor(requestor)?;
        let mut may = false;
        for relation in std::iter::once(OWNER_RELATION)
            .chain(resource.relations.iter().map(|r| r.name.as_str()))
        {
            if acp_view::manages(view, policy_id, &compiled, &object, relation, &actor).await? {
                may = true;
                break;
            }
        }
        if !may {
            return Err(refused());
        }
        let grants = document::grants(view, policy_id, &object).await?;
        let mut relationships = Vec::new();
        for relation in std::iter::once(OWNER_RELATION)
            .chain(resource.relations.iter().map(|r| r.name.as_str()))
        {
            for (_, subject) in grants.iter().filter(|(name, _)| name == relation) {
                relationships.push(DocumentRelationship {
                    relation: relation.to_owned(),
                    subject: document::shown(subject),
                });
            }
        }
        Ok(relationships)
    }

    async fn observe_actor_relationship(
        &self,
        observation: crate::ActorRelationshipObservation<'_>,
    ) -> Result<bool> {
        if observation.requester.is_wildcard() || observation.target.is_wildcard() {
            return Err(Error::PermissionDenied(
                "an explicit actor DID is required".into(),
            ));
        }
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .observe_actor_relationship(observation)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        // Authority comes first: a caller who may not manage the relation
        // learns nothing, not even whether the document is registered.
        let refused = || Error::NotManager {
            operation: "observe relationship".into(),
        };
        let object = Object::new(observation.resource, observation.document);
        let Some((_, compiled)) = self.model(observation.policy, &object).await? else {
            return Err(refused());
        };
        let view = self.view()?;
        let actor = acp_view::actor(observation.requester)?;
        let owner = acp_view::holds(
            view,
            observation.policy,
            &compiled,
            acp_view::LIMITS,
            &object,
            OWNER_RELATION,
            &actor,
        )
        .await?;
        let declared = resource(&compiled, observation.resource)?
            .relations
            .iter()
            .any(|relation| relation.name.as_str() == observation.relation);
        if !owner {
            let manages = declared
                && acp_view::manages(
                    view,
                    observation.policy,
                    &compiled,
                    &object,
                    observation.relation,
                    &actor,
                )
                .await?;
            if !manages {
                return Err(refused());
            }
        }
        if !declared {
            return Err(Error::RelationNotFound {
                resource: observation.resource.to_owned(),
                relation: observation.relation.to_owned(),
            });
        }
        let target = acp_view::actor(observation.target)?;
        document::has(
            view,
            observation.policy,
            &Grant::new(object, observation.relation, Subject::Actor(target)),
        )
        .await
    }

    async fn check_named_permission(
        &self,
        subject: &Did,
        permission: &str,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if subject.is_wildcard() {
            return Err(Error::PermissionDenied(
                "an explicit actor DID is required".into(),
            ));
        }
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .check_named_permission(subject, permission, policy_id, resource_name, doc_id)
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        let object = Object::new(resource_name, doc_id);
        match self
            .holds(&acp_view::actor(subject)?, permission, policy_id, &object)
            .await
        {
            Ok(held) => Ok(held.unwrap_or(false)),
            Err(Error::Evaluation(acp_rs::eval::EvalError::UnknownName { resource, name })) => {
                Err(Error::RelationNotFound {
                    resource: resource.to_string(),
                    relation: name.to_string(),
                })
            }
            Err(error) => Err(error),
        }
    }

    async fn decide_relationship_change(
        &self,
        requestor: &Did,
        target: TupleSubject,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relation: &str,
        delete: bool,
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let result = self
                .scoped(scope.store())
                .decide_relationship_change(
                    requestor,
                    target,
                    policy_id,
                    resource_name,
                    doc_id,
                    relation,
                    delete,
                )
                .await?;
            scope.commit().await?;
            return Ok(result);
        }
        let subject = document::change_subject(&target)
            .ok_or_else(|| Error::UnsupportedSubject(target.to_string()))?;
        let object = Object::new(resource_name, doc_id);
        self.authorize_change(requestor, &subject, policy_id, &object, relation, delete)
            .await?;
        let held = document::has(
            self.view()?,
            policy_id,
            &Grant::new(object, relation, subject),
        )
        .await?;
        Ok(held == delete)
    }
}
