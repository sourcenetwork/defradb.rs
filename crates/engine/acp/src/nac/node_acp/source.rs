use std::fmt::Write as _;
use std::sync::Arc;

use identity::Did;
use zanzibar::{Relationship, Subject};

use super::operations::ChangeSubject;
use super::{NacStatus, NodeACP, NODE_OBJECT_ID};
use crate::error::{Error, Result};
use crate::nac::delegation::NacRelation;
use crate::nac::permission::NodePermission;
use crate::nac::policy::{NODE_POLICY_ID, NODE_RESOURCE_NAME};
use crate::zanzibar::store::TransactionZanzibarStore;

fn source_object(source: &str) -> Result<String> {
    if source.is_empty() || source.len() > 256 {
        return Err(Error::InvalidPolicy(
            "invalid permission grant source".into(),
        ));
    }
    let mut result = String::from("source.");
    for byte in source.as_bytes() {
        write!(&mut result, "{byte:02x}").expect("writing a string cannot fail");
    }
    Ok(result)
}

fn source_relationship(
    permission: NodePermission,
    parent_source: Option<&str>,
    subject_kind: &str,
    subject: &str,
) -> Result<Relationship> {
    let object = match parent_source {
        Some(source) => source_object(source)?,
        None => NODE_OBJECT_ID.to_owned(),
    };
    let subject = match subject_kind {
        "source" => {
            let child = source_object(subject)?;
            if child == object {
                return Err(Error::InvalidPolicy(
                    "a permission source cannot contain itself".into(),
                ));
            }
            Subject::entity_set(NODE_RESOURCE_NAME, child, permission.as_str())
        }
        "actor" if parent_source.is_some() => {
            let actor =
                Did::new(subject).map_err(|error| Error::InvalidPolicy(error.to_string()))?;
            if actor.is_wildcard() {
                return Err(Error::InvalidPolicy(
                    "source members require an explicit actor".into(),
                ));
            }
            Subject::Entity(actor)
        }
        _ => {
            return Err(Error::InvalidPolicy(
                "invalid permission source subject".into(),
            ))
        }
    };
    let relation = Relationship::new(NODE_RESOURCE_NAME, object, permission.as_str(), subject);
    Ok(relation)
}

/// A [`NodeACP`] bound to a caller's [`TransactionZanzibarStore`], statically
/// ensuring source-edge reads and writes only run inside a transaction.
pub struct TransactionNodeACP(NodeACP);

impl TransactionNodeACP {
    /// Create a transaction-bound `NodeACP` over `store`.
    pub fn new(store: Arc<TransactionZanzibarStore>) -> Self {
        Self(NodeACP::new(store))
    }

    pub(super) fn from_node_acp(nac: NodeACP) -> Self {
        Self(nac)
    }

    /// Load existing NAC state from the bound transaction store.
    pub async fn load(&self) -> Result<()> {
        self.0.load().await
    }

    /// Inspect one source edge through a validated transaction-bound range.
    pub async fn source_permission_matches(
        &self,
        permission: NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> Result<bool> {
        let relation = source_relationship(permission, parent_source, subject_kind, subject)?;
        let subjects = self
            .0
            .store
            .get_relation_subjects(
                NODE_POLICY_ID,
                &relation.resource,
                &relation.object_id,
                &relation.relation,
            )
            .await?;
        Ok(subjects.contains(&relation.subject) != delete)
    }

    /// Change one independent edge in the node permission's source graph.
    /// The transaction owner commits or discards the relationship. The edge
    /// passes the same authority gate as a direct grant of its permission.
    pub async fn change_source_permission(
        &self,
        requestor: &Did,
        permission: NodePermission,
        parent_source: Option<&str>,
        subject_kind: &str,
        subject: &str,
        delete: bool,
    ) -> Result<bool> {
        if self.0.status().await != NacStatus::Enabled {
            return Err(Error::NotOwner {
                operation: "change source permission".into(),
            });
        }
        let relation = source_relationship(permission, parent_source, subject_kind, subject)?;
        let wildcard = Did::wildcard();
        let subject = match &relation.subject {
            Subject::Entity(actor) => ChangeSubject::Actor(actor),
            Subject::EntitySet { .. } => ChangeSubject::Source,
            _ => ChangeSubject::Actor(&wildcard),
        };
        self.0
            .authorize_change(
                requestor,
                NacRelation::Permission(permission),
                subject,
                delete,
                "change source permission",
            )
            .await?;
        let exists = self
            .0
            .store
            .has_relationship(
                NODE_POLICY_ID,
                &relation.resource,
                &relation.object_id,
                &relation.relation,
                &relation.subject,
            )
            .await?;
        if delete {
            if exists {
                self.0
                    .store
                    .delete_relationship(NODE_POLICY_ID, &relation)
                    .await?;
            }
        } else if !exists {
            self.0
                .store
                .store_relationship(NODE_POLICY_ID, &relation)
                .await?;
        }
        Ok(if delete { exists } else { !exists })
    }
}
