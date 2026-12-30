//! DocumentACP trait implementation for ZanzibarDocumentACP.

use async_trait::async_trait;

use identity::Did;
use zanzibar::types::{Relationship, Subject};

use super::{ZanzibarDocumentACP, OWNER_RELATION};
use crate::dac::{DocumentACP, DocumentRelationship};
use crate::error::{Error, Result};
use crate::identity::Identity;
use crate::permission::DocumentPermission;

fn actor_subject(actor: &Did) -> Subject {
    if actor.is_wildcard() {
        Subject::Wildcard
    } else {
        Subject::Entity(actor.clone())
    }
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for ZanzibarDocumentACP {
    #[allow(clippy::too_many_arguments)]
    async fn change_node_admin_relationship(
        &self,
        view: datastore::NamespaceView,
        actor: &Did,
        target: Subject,
        policy_id: &str,
        resource: &str,
        doc_id: &str,
        relation: &str,
        delete: bool,
    ) -> Result<bool> {
        self.change_administrative_relationship(
            view, actor, target, policy_id, resource, doc_id, relation, delete,
        )
        .await
    }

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

    async fn register_doc_object(
        &self,
        identity: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        relationships: &[crate::DerivedRelationship],
    ) -> Result<()> {
        if let Some(scope) = self.store.begin_scope(false).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .register_doc_object(identity, policy_id, resource_name, doc_id, relationships)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        let known = self.engine.snapshot().lookup.has_policy(policy_id)
            || self.store.has_policy(policy_id).await?;
        if !known {
            self.store
                .store_policy(&Self::create_default_policy(policy_id, resource_name))
                .await?;
        }

        let subjects = self
            .store
            .get_relation_subjects(policy_id, resource_name, doc_id, OWNER_RELATION)
            .await?;

        if subjects.len() == 1 && subjects[0].as_entity() == Some(identity) {
            return Ok(());
        }
        if !subjects.is_empty() {
            tracing::warn!(
                target: "acp::audit",
                event = "document_registration_failed",
                owner = %identity,
                collection = %resource_name,
                doc_id = %doc_id,
                reason = "already_registered",
                "Document registration failed: already registered"
            );
            return Err(Error::DocumentAlreadyRegistered(format!(
                "{}:{}",
                resource_name, doc_id
            )));
        }

        let rel =
            Relationship::with_entity(resource_name, doc_id, OWNER_RELATION, identity.clone());
        self.store.store_relationship(policy_id, &rel).await?;
        self.store_derived(policy_id, resource_name, doc_id, relationships)
            .await?;

        tracing::info!(
            target: "acp::audit",
            event = "document_registered",
            owner = %identity,
            collection = %resource_name,
            doc_id = %doc_id,
            "Document registered with Zanzibar ACP"
        );

        Ok(())
    }

    async fn is_doc_registered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .is_doc_registered(policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        let subjects = self
            .store
            .get_relation_subjects(policy_id, resource_name, doc_id, OWNER_RELATION)
            .await?;

        Ok(!subjects.is_empty())
    }

    /// A document awaiting its owner (`ZanzibarStore::awaits_owner`) is not
    /// unregistered: its missing owner opens nothing
    /// (`defra.backup.car.import.access_control`).
    async fn is_doc_unregistered(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<bool> {
        Ok(self
            .document_registration(policy_id, resource_name, doc_id)
            .await?
            == crate::DocumentRegistration::Public)
    }

    /// Live with an owner; awaited with none while a backup import's owner
    /// for it is on its way, so nobody reads it and no collection policy
    /// opens it; public otherwise. Both reads come from one snapshot.
    async fn document_registration(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<crate::DocumentRegistration> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .document_registration(policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }
        if self
            .is_doc_registered(policy_id, resource_name, doc_id)
            .await?
        {
            return Ok(crate::DocumentRegistration::Live);
        }
        if self
            .store
            .awaits_owner(policy_id, resource_name, doc_id)
            .await?
        {
            return Ok(crate::DocumentRegistration::Awaited);
        }
        Ok(crate::DocumentRegistration::Public)
    }

    async fn get_doc_owner(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Option<Did>> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .get_doc_owner(policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        let owner = self
            .store
            .get_relation_subjects(policy_id, resource_name, doc_id, OWNER_RELATION)
            .await?
            .into_iter()
            .next();

        Ok(owner.and_then(|subject| subject.as_entity().cloned()))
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
            let scoped = self.scoped(scope.store());
            let result = scoped
                .check_doc_access(identity, permission, policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        if !self
            .is_doc_registered(policy_id, resource_name, doc_id)
            .await?
        {
            // Public, unless it awaits the owner a backup import restores.
            return Ok(!self
                .store
                .awaits_owner(policy_id, resource_name, doc_id)
                .await?);
        }

        let subject = match identity {
            Identity::Authenticated(did) => did.clone(),
            Identity::Anonymous => Did::wildcard(),
        };

        let engine = self.ensure_policy(policy_id, resource_name).await?;

        let granted = if permission == DocumentPermission::Read {
            // Read access is granted if the caller has any of the
            // implies-read permissions — matches Go's ImplyDocumentReadPerm.
            let mut result = false;
            for perm in DocumentPermission::implies_read_permissions() {
                match engine
                    .check(policy_id, resource_name, doc_id, perm.as_str(), &subject)
                    .await
                {
                    Ok(true) => {
                        result = true;
                        break;
                    }
                    Ok(false) => continue,
                    Err(e) => return Err(Error::from(e)),
                }
            }
            result
        } else {
            let relation = Self::permission_to_relation(permission);
            engine
                .check(policy_id, resource_name, doc_id, relation, &subject)
                .await?
        };

        if granted {
            tracing::debug!(
                target: "acp::audit",
                event = "permission_granted",
                subject = %subject,
                permission = ?permission,
                collection = %resource_name,
                doc_id = %doc_id,
                "Permission granted via Zanzibar"
            );
        } else {
            tracing::info!(
                target: "acp::audit",
                event = "permission_denied",
                subject = %subject,
                permission = ?permission,
                collection = %resource_name,
                doc_id = %doc_id,
                "Permission denied: no matching relation"
            );
        }

        Ok(granted)
    }

    async fn list_relationships(
        &self,
        requestor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<Vec<DocumentRelationship>> {
        if let Some(scope) = self.store.begin_scope(true).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .list_relationships(requestor, policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }
        let refused = || Error::NotManager {
            operation: "list relationships".into(),
        };
        if requestor.is_wildcard() {
            return Err(refused());
        }
        let policy = self
            .store
            .get_policy(policy_id)
            .await?
            .unwrap_or_else(|| Self::create_default_policy(policy_id, resource_name));
        let resource = policy
            .get_resource(resource_name)
            .ok_or_else(|| Error::ResourceNotFound(resource_name.to_owned()))?;
        if !self
            .is_owner(requestor, policy_id, resource_name, doc_id)
            .await?
        {
            let mut engine = self.engine.snapshot();
            engine.add_policy(&policy);
            let mut manages = false;
            for relation in resource.relations.iter().filter(|r| !r.manages.is_empty()) {
                if engine
                    .check(policy_id, resource_name, doc_id, &relation.name, requestor)
                    .await?
                {
                    manages = true;
                    break;
                }
            }
            if !manages {
                return Err(refused());
            }
        }
        let mut relationships = Vec::new();
        for relation in &resource.relations {
            for subject in self
                .store
                .get_relation_subjects(policy_id, resource_name, doc_id, &relation.name)
                .await?
            {
                relationships.push(DocumentRelationship {
                    relation: relation.name.clone(),
                    subject: subject.to_string(),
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
            let scoped = self.scoped(scope.store());
            let result = scoped.observe_actor_relationship(observation).await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }
        // Authority comes first: a caller who may not manage the relation
        // learns nothing, not even whether the document is registered.
        match self
            .check_manage_relation(
                observation.requester,
                observation.policy,
                observation.resource,
                observation.document,
                observation.relation,
                "observe",
            )
            .await
        {
            Ok(()) => {}
            Err(Error::NotOwner { .. } | Error::NotManager { .. }) => {
                return Err(Error::NotManager {
                    operation: "observe relationship".into(),
                });
            }
            Err(error) => return Err(error),
        }
        if !self
            .is_doc_registered(
                observation.policy,
                observation.resource,
                observation.document,
            )
            .await?
        {
            return Err(Error::DocumentNotRegistered(
                observation.document.to_owned(),
            ));
        }
        let policy = self
            .store
            .get_policy(observation.policy)
            .await?
            .ok_or_else(|| Error::PolicyNotFound(observation.policy.to_owned()))?;
        if policy
            .get_relation(observation.resource, observation.relation)
            .is_none()
        {
            return Err(Error::RelationNotFound {
                resource: observation.resource.to_owned(),
                relation: observation.relation.to_owned(),
            });
        }
        Ok(self
            .store
            .has_relationship(
                observation.policy,
                observation.resource,
                observation.document,
                observation.relation,
                &Subject::entity(observation.target.clone()),
            )
            .await?)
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
            let scoped = self.scoped(scope.store());
            let result = scoped
                .check_named_permission(subject, permission, policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }
        if !self
            .is_doc_registered(policy_id, resource_name, doc_id)
            .await?
        {
            return Ok(false);
        }
        let policy = self
            .store
            .get_policy(policy_id)
            .await?
            .ok_or_else(|| Error::PolicyNotFound(policy_id.to_owned()))?;
        let mut engine = zanzibar::PermissionEngine::new(self.store.clone());
        engine.add_policy(&policy);
        Ok(engine
            .check(policy_id, resource_name, doc_id, permission, subject)
            .await?)
    }

    async fn add_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        // The actor path is a thin wrapper over the general subject path, so
        // authority and floor validation run through a single implementation.
        self.add_relationship(
            requestor,
            actor_subject(target),
            policy_id,
            collection_id,
            doc_id,
            relation,
            managing_relations,
        )
        .await
    }

    async fn add_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(false).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .add_relationship(
                    requestor,
                    target,
                    policy_id,
                    collection_id,
                    doc_id,
                    relation,
                    _managing_relations,
                )
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        self.ensure_policy(policy_id, collection_id).await?;

        if relation == OWNER_RELATION {
            return Err(Error::InvalidRelation(
                "cannot add owner relation".to_string(),
            ));
        }

        self.check_manage_relation(
            requestor,
            policy_id,
            collection_id,
            doc_id,
            relation,
            "create",
        )
        .await?;

        // Soundness floor: a declared relation's subject must satisfy its
        // `types:` (and any cross-object reference must point at a declared
        // resource) before it is stored. Undeclared relations are still accepted
        // — relation-vs-policy validation is an adapter-layer concern in Go, and
        // an undeclared relation carries no type contract to enforce.
        let rel = Relationship::new(collection_id, doc_id, relation, target);
        let policy = self
            .store
            .get_policy(policy_id)
            .await?
            .ok_or_else(|| Error::InvalidPolicy(format!("policy '{}' not found", policy_id)))?;
        self.check_link(requestor, &policy, &rel).await?;
        if policy.get_relation(collection_id, relation).is_some() {
            rel.validate(&policy)?;
        }

        let has = self
            .store
            .has_relationship(policy_id, collection_id, doc_id, relation, &rel.subject)
            .await?;
        if has {
            return Ok(false);
        }

        self.store.store_relationship(policy_id, &rel).await?;

        tracing::info!(
            target: "acp::audit",
            event = "relationship_added",
            requestor = %requestor,
            subject = %rel.subject,
            relation = %relation,
            collection = %collection_id,
            doc_id = %doc_id,
            "Relationship added via Zanzibar"
        );

        Ok(true)
    }

    async fn delete_actor_relationship(
        &self,
        requestor: &Did,
        target: &Did,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        managing_relations: &[String],
    ) -> Result<bool> {
        // The actor path is a thin wrapper over the general subject path, so
        // authority runs through a single implementation.
        self.delete_relationship(
            requestor,
            actor_subject(target),
            policy_id,
            collection_id,
            doc_id,
            relation,
            managing_relations,
        )
        .await
    }

    async fn delete_relationship(
        &self,
        requestor: &Did,
        target: Subject,
        policy_id: &str,
        collection_id: &str,
        doc_id: &str,
        relation: &str,
        _managing_relations: &[String],
    ) -> Result<bool> {
        if let Some(scope) = self.store.begin_scope(false).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .delete_relationship(
                    requestor,
                    target,
                    policy_id,
                    collection_id,
                    doc_id,
                    relation,
                    _managing_relations,
                )
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        self.ensure_policy(policy_id, collection_id).await?;

        if relation == OWNER_RELATION {
            return Err(Error::InvalidRelation(
                "cannot delete owner relation".to_string(),
            ));
        }

        self.check_manage_relation(
            requestor,
            policy_id,
            collection_id,
            doc_id,
            relation,
            "delete",
        )
        .await?;

        // No floor validation on the revoke path: type validation guards what a
        // grant introduces, but a revoke only removes an existing edge.
        let rel = Relationship::new(collection_id, doc_id, relation, target);
        let deleted = self.store.delete_relationship(policy_id, &rel).await?;

        if deleted {
            tracing::info!(
                target: "acp::audit",
                event = "relationship_deleted",
                requestor = %requestor,
                subject = %rel.subject,
                relation = %relation,
                collection = %collection_id,
                doc_id = %doc_id,
                "Relationship deleted via Zanzibar"
            );
        } else {
            tracing::debug!(
                target: "acp::audit",
                event = "relationship_not_found",
                requestor = %requestor,
                subject = %rel.subject,
                relation = %relation,
                collection = %collection_id,
                doc_id = %doc_id,
                "Relationship does not exist"
            );
        }

        Ok(deleted)
    }

    async fn transfer_doc_object(
        &self,
        actor: &Did,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
        new_owner: &Did,
    ) -> Result<()> {
        if let Some(scope) = self.store.begin_scope(false).await? {
            self.scoped(scope.store())
                .transfer_owner(actor, policy_id, resource_name, doc_id, new_owner)
                .await?;
            scope.commit().await?;
            return Ok(());
        }
        self.transfer_owner(actor, policy_id, resource_name, doc_id, new_owner)
            .await
    }

    async fn unregister_doc_object(
        &self,
        policy_id: &str,
        resource_name: &str,
        doc_id: &str,
    ) -> Result<()> {
        if let Some(scope) = self.store.begin_scope(false).await? {
            let scoped = self.scoped(scope.store());
            let result = scoped
                .unregister_doc_object(policy_id, resource_name, doc_id)
                .await?;
            drop(scoped);
            scope.commit().await?;
            return Ok(result);
        }

        self.store
            .delete_object_relationships(policy_id, resource_name, doc_id)
            .await?;

        tracing::info!(
            target: "acp::audit",
            event = "document_unregistered",
            collection = %resource_name,
            doc_id = %doc_id,
            "Document unregistered from Zanzibar ACP"
        );

        Ok(())
    }
}
