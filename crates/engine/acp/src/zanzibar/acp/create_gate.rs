//! The relationships a document's `@policy(relation:)` fields carry, stored
//! with its owner when the local engine registers it. The create that
//! registers decides `create` over them first, in the same transaction
//! (`register_created_doc` in the db crate). A relationship added later
//! through a relation `create` follows is decided here.

use identity::Did;
use zanzibar::types::{Policy, Relationship, Subject};

use super::ZanzibarDocumentACP;
use crate::create_decision::{authorize_create_through, followed_relations};
use crate::error::{Error, Result};
use crate::DerivedRelationship;

impl ZanzibarDocumentACP {
    /// Store `derived` on `doc_id`, each an edge to the linked object.
    pub(super) async fn store_derived(
        &self,
        policy_id: &str,
        resource: &str,
        doc_id: &str,
        derived: &[DerivedRelationship],
    ) -> Result<()> {
        for link in derived {
            let edge = Relationship::try_new(
                resource,
                doc_id,
                link.relation.as_str(),
                Subject::entity_set(
                    link.target_resource.as_str(),
                    link.target_doc_id.as_str(),
                    "",
                ),
            )?;
            self.store.store_relationship(policy_id, &edge).await?;
        }
        Ok(())
    }

    /// Refuse `link` unless `actor` could create the document with it: a
    /// relationship in a relation the resource's `create` follows files the
    /// document under the object it names. The links the document already
    /// holds in that relation are not consulted, or the object it was created
    /// under would vouch for any other. `link` names an object only, because
    /// the engine follows a userset of an object to the object.
    pub(super) async fn check_link(
        &self,
        actor: &Did,
        policy: &Policy,
        link: &Relationship,
    ) -> Result<()> {
        let Some(create) = policy
            .get_resource(&link.resource)
            .filter(|resource| resource.is_create_gated())
            .and_then(|resource| resource.collection_create.as_deref())
        else {
            return Ok(());
        };
        let followed = followed_relations(create)?;
        if !followed.contains(&link.relation) {
            return Ok(());
        }
        let admitted = match &link.subject {
            Subject::EntitySet {
                resource,
                object_id,
                relation,
            } if relation.is_empty() => {
                let mut links = vec![DerivedRelationship {
                    relation: link.relation.clone(),
                    target_resource: resource.clone(),
                    target_doc_id: object_id.clone(),
                }];
                for relation in followed.iter().filter(|name| **name != link.relation) {
                    let held = self
                        .store
                        .get_relation_targets(&policy.id, &link.resource, &link.object_id, relation)
                        .await?;
                    links.extend(held.into_iter().map(|target| DerivedRelationship {
                        relation: relation.clone(),
                        target_resource: target.resource,
                        target_doc_id: target.object_id,
                    }));
                }
                authorize_create_through(self, actor, &policy.id, create, &links).await?
            }
            _ => false,
        };
        if admitted {
            return Ok(());
        }
        Err(Error::LinkNotAuthorized(format!(
            "{actor} may not link {}/{} through relation '{}': its collection's create requires \
             '{create}'",
            link.resource, link.object_id, link.relation
        )))
    }
}
