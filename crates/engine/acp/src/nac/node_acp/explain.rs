//! Why a subject holds each node permission.

use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};
use zanzibar::{Subject, ZanzibarStore};

use super::{NacStatus, NodeACP, NODE_OBJECT_ID};
use crate::error::{Error, Result};
use crate::nac::delegation::{PermissionProvenance, PermissionVia};
use crate::nac::permission::NodePermission;
use crate::nac::policy::{ADMIN_RELATION, NODE_POLICY_ID, NODE_RESOURCE_NAME};

const SOURCE_PREFIX: &str = "source.";

fn source_name(object: &str) -> Option<String> {
    let hex = object.strip_prefix(SOURCE_PREFIX)?;
    let bytes = (0..hex.len())
        .step_by(2)
        .map(|at| u8::from_str_radix(hex.get(at..at + 2)?, 16).ok())
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(bytes).ok()
}

impl<S> NodeACP<S>
where
    S: ZanzibarStore + ?Sized + 'static,
{
    /// Every way `subject` holds each node permission in the stored
    /// relationships, for a requester who is `subject`, an admin, or holds
    /// `NacStatus`. The Zanzibar engine's explanation decides whether each
    /// permission is held; the stored tuples name how. Each source that names
    /// `subject` contributes one `Source` entry: its shortest chain of sources
    /// from the node, outermost first, the lexicographically smallest when
    /// several are equally short. A permission's `Source` entries are sorted
    /// by chain. The requester gate reads stored relationships, so disabling
    /// NAC never discloses other subjects' grants; while NAC is not enabled
    /// every operation is allowed whatever this reports.
    pub async fn explain_subject(
        &self,
        requestor: &Did,
        subject: &Did,
    ) -> Result<Vec<PermissionProvenance>> {
        if requestor != subject
            && !self.is_admin_persisted(requestor).await?
            && !self
                .check_permission_persisted(requestor, NodePermission::NacStatus)
                .await?
        {
            return Err(Error::NotOwner {
                operation: "explain node permissions".into(),
            });
        }
        if self.status().await == NacStatus::NotConfigured {
            return Ok(Vec::new());
        }
        let owner = self.is_owner(subject).await;
        let admin = self.has_direct(ADMIN_RELATION, subject).await?;
        let engine = self.engine.snapshot();
        let mut provenance = Vec::new();
        for &permission in NodePermission::all() {
            let explanation = engine
                .explain(
                    NODE_POLICY_ID,
                    NODE_RESOURCE_NAME,
                    NODE_OBJECT_ID,
                    permission.as_str(),
                    subject,
                )
                .await?;
            if !explanation.granted {
                continue;
            }
            let before = provenance.len();
            if owner {
                provenance.push(PermissionProvenance {
                    permission,
                    via: PermissionVia::Owner,
                });
            }
            if admin {
                provenance.push(PermissionProvenance {
                    permission,
                    via: PermissionVia::Admin,
                });
            }
            if self.has_direct(permission.as_str(), subject).await? {
                provenance.push(PermissionProvenance {
                    permission,
                    via: PermissionVia::Direct,
                });
            }
            for path in self.source_paths(permission, subject).await? {
                provenance.push(PermissionProvenance {
                    permission,
                    via: PermissionVia::Source { path },
                });
            }
            if provenance.len() == before {
                return Err(Error::InvalidPolicy(format!(
                    "node permission '{permission}' is granted through no stored relationship"
                )));
            }
        }
        Ok(provenance)
    }

    async fn has_direct(&self, relation: &str, subject: &Did) -> Result<bool> {
        for candidate in [Subject::Entity(subject.clone()), Subject::Wildcard] {
            if self
                .store
                .has_relationship(
                    NODE_POLICY_ID,
                    NODE_RESOURCE_NAME,
                    NODE_OBJECT_ID,
                    relation,
                    &candidate,
                )
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// One chain of sources from the node to each source naming `subject`
    /// for `permission`, sorted. The breadth-first walk expands each level in
    /// chain order and visits each source once, so a source's chain is its
    /// shortest, and the lexicographically smallest among equally short ones:
    /// two such chains first differ before the source, at an earlier source
    /// whose own chain is the smallest at its level and so expanded first.
    async fn source_paths(
        &self,
        permission: NodePermission,
        subject: &Did,
    ) -> Result<Vec<Vec<String>>> {
        let relation = permission.as_str();
        let mut visited = RapidHashSet::new();
        let mut level = vec![(Vec::new(), NODE_OBJECT_ID.to_owned())];
        let mut paths = Vec::new();
        while !level.is_empty() {
            // Distinct sources have distinct names, so no two chains tie.
            level.sort_unstable();
            let mut next_level = Vec::new();
            for (path, object) in level {
                for member in self
                    .store
                    .get_relation_subjects(NODE_POLICY_ID, NODE_RESOURCE_NAME, &object, relation)
                    .await?
                {
                    match member {
                        Subject::Entity(actor) if !path.is_empty() && actor == *subject => {
                            paths.push(path.clone());
                        }
                        Subject::EntitySet {
                            resource,
                            object_id,
                            relation: member_relation,
                        } if resource == NODE_RESOURCE_NAME
                            && member_relation == relation
                            && visited.insert(object_id.clone()) =>
                        {
                            let Some(name) = source_name(&object_id) else {
                                continue;
                            };
                            let mut next = path.clone();
                            next.push(name);
                            next_level.push((next, object_id));
                        }
                        _ => {}
                    }
                }
            }
            level = next_level;
        }
        paths.sort_unstable();
        Ok(paths)
    }
}

#[cfg(test)]
#[path = "../../../tests/unit/nac_explain.rs"]
mod tests;
