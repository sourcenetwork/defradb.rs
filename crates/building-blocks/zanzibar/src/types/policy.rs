use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

use super::relationship::Relationship;
use super::resource::{Relation, Resource};
use crate::error::{Error, Result};
use crate::expression::RelationExpression;

/// Permission rules selected when a policy is created.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PolicySpecification {
    #[default]
    None,
    Defra,
}

impl PolicySpecification {
    pub const fn is_none(&self) -> bool {
        matches!(self, Self::None)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<Resource>,
    pub resources: Vec<Resource>,
    #[serde(default)]
    pub attributes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "PolicySpecification::is_none")]
    pub specification: PolicySpecification,
    /// The DID that added the policy, recorded by the node that stored it.
    /// Absent for a policy this node never added (one fetched from a remote
    /// ACP) and for a body written before the field existed; attaching such
    /// a policy needs a node `add-dac-policy` grant.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub author: Option<String>,
}

impl Policy {
    pub fn new(id: impl Into<String>, name: impl Into<String>) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            description: String::new(),
            actor: None,
            resources: Vec::new(),
            attributes: BTreeMap::new(),
            specification: PolicySpecification::None,
            author: None,
        }
    }

    /// Record `author` as the DID that added the policy.
    pub fn with_author(mut self, author: impl Into<String>) -> Self {
        self.author = Some(author.into());
        self
    }

    pub fn with_resource(mut self, resource: Resource) -> Self {
        self.resources.push(resource);
        self
    }

    pub fn get_resource(&self, name: &str) -> Option<&Resource> {
        self.resources
            .iter()
            .find(|r| r.name == name)
            .or_else(|| self.actor.as_ref().filter(|actor| actor.name == name))
    }

    pub fn get_relation(&self, resource: &str, relation: &str) -> Option<&Relation> {
        self.get_resource(resource)
            .and_then(|r| r.get_relation(relation))
    }

    pub fn get_managers_for_relation(&self, resource: &str, relation: &str) -> Vec<&str> {
        self.get_resource(resource)
            .map(|r| {
                r.relations
                    .iter()
                    .filter(|rel| rel.manages.iter().any(|m| m == relation))
                    .map(|rel| rel.name.as_str())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The relations of `resource` that the managers of `relation` are
    /// computed from on the same object: each manager, and every relation its
    /// expression reads there, a tuple-to-userset's tuple relation included,
    /// and a fixed-target arrow's relation when the arrow names this resource
    /// (its fixed object may be the object asked about). A revocation of a
    /// tuple of any other relation cannot take away an actor's authority to
    /// change `relation` on that object.
    pub fn management_sources(&self, resource: &str, relation: &str) -> Vec<String> {
        let Some(found) = self.get_resource(resource) else {
            return Vec::new();
        };
        let mut sources: Vec<String> = Vec::new();
        let mut pending: Vec<String> = self
            .get_managers_for_relation(resource, relation)
            .into_iter()
            .map(str::to_owned)
            .collect();
        while let Some(name) = pending.pop() {
            if sources.contains(&name) {
                continue;
            }
            if let Some(rel) = found.get_relation(&name) {
                Self::expression_relations(resource, &rel.expression, &mut pending);
            }
            sources.push(name);
        }
        sources.sort();
        sources
    }

    /// The relations of `resource` that `expression` may read on the same
    /// object.
    fn expression_relations(
        resource: &str,
        expression: &RelationExpression,
        into: &mut Vec<String>,
    ) {
        match expression {
            RelationExpression::ComputedUserset { relation } => into.push(relation.clone()),
            RelationExpression::TupleToUserset { tuple_relation, .. } => {
                into.push(tuple_relation.clone())
            }
            // A fixed-target arrow reads its relation on the one object it
            // names. Validation lets that object be of this resource, and the
            // sources do not know which object is asked about, so an arrow to
            // this resource counts its relation: a revocation of that
            // relation on another object then over-refuses, never under.
            RelationExpression::FixedTargetUserset {
                target_resource,
                computed_relation,
                ..
            } => {
                if target_resource == resource {
                    into.push(computed_relation.clone())
                }
            }
            RelationExpression::Union(parts) | RelationExpression::Intersection(parts) => {
                for part in parts {
                    Self::expression_relations(resource, part, into);
                }
            }
            RelationExpression::Difference { base, subtract } => {
                Self::expression_relations(resource, base, into);
                Self::expression_relations(resource, subtract, into);
            }
            _ => {}
        }
    }

    pub fn validate(&self) -> Result<()> {
        for resource in self.resources.iter().chain(self.actor.iter()) {
            for relation in &resource.relations {
                self.validate_expression(&resource.name, &relation.expression)?;
            }
        }
        Ok(())
    }

    pub fn validate_dpi(&self) -> Result<()> {
        for resource in &self.resources {
            if resource.get_relation("owner").is_none() {
                return Err(Error::DpiMissingOwner {
                    resource: resource.name.clone(),
                });
            }

            for relation in &resource.relations {
                if relation.name == "owner" {
                    continue;
                }

                if relation.expression.is_this() {
                    continue;
                }

                if !Self::expression_includes_owner(&relation.expression) {
                    return Err(Error::DpiExpressionMissingOwner {
                        resource: resource.name.clone(),
                        relation: relation.name.clone(),
                    });
                }

                if let Some(op) = Self::find_disallowed_operation(&relation.expression) {
                    return Err(Error::DpiDisallowedOperation {
                        resource: resource.name.clone(),
                        relation: relation.name.clone(),
                        operation: op,
                    });
                }
            }
        }
        Ok(())
    }

    fn expression_includes_owner(expr: &RelationExpression) -> bool {
        match expr {
            RelationExpression::This => false,
            RelationExpression::ComputedUserset { relation } => relation == "owner",
            RelationExpression::TupleToUserset {
                computed_relation, ..
            } => computed_relation == "owner",
            // A fixed-target arrow asks the target object's relation, which is
            // not this object's `owner`, so it says nothing about this object.
            RelationExpression::FixedTargetUserset { .. } => false,
            RelationExpression::Union(exprs) => exprs.iter().any(Self::expression_includes_owner),
            // Intersection requires `owner` in EVERY branch. An actor only gains
            // access through an intersection if they satisfy all branches, so the
            // "owner always has access" guarantee holds only when each branch grants
            // the owner (e.g. `(owner + a) & (owner + b)`). Using `.any()` here would
            // let `owner & reader` pass DPI while leaving a pure owner without access.
            RelationExpression::Intersection(exprs) => {
                exprs.iter().all(Self::expression_includes_owner)
            }
            RelationExpression::Difference { base, subtract } => {
                Self::expression_includes_owner(base) || Self::expression_includes_owner(subtract)
            }
        }
    }

    fn find_disallowed_operation(expr: &RelationExpression) -> Option<String> {
        match expr {
            RelationExpression::This => None,
            RelationExpression::ComputedUserset { .. } => None,
            RelationExpression::TupleToUserset { .. } => None,
            RelationExpression::FixedTargetUserset { .. } => None,
            RelationExpression::Union(exprs) => {
                exprs.iter().find_map(Self::find_disallowed_operation)
            }
            RelationExpression::Intersection(exprs) => {
                exprs.iter().find_map(Self::find_disallowed_operation)
            }
            RelationExpression::Difference { base, subtract } => {
                Self::find_disallowed_operation(base)
                    .or_else(|| Self::find_disallowed_operation(subtract))
            }
        }
    }

    fn validate_expression(&self, resource_name: &str, expr: &RelationExpression) -> Result<()> {
        match expr {
            RelationExpression::This => Ok(()),
            RelationExpression::ComputedUserset { relation } => {
                if self.get_relation(resource_name, relation).is_none() {
                    return Err(Error::InvalidPolicy(format!(
                        "ComputedUserset references non-existent relation '{}' in resource '{}'",
                        relation, resource_name
                    )));
                }
                Ok(())
            }
            RelationExpression::TupleToUserset {
                tuple_relation,
                computed_relation,
            } => {
                if self.get_relation(resource_name, tuple_relation).is_none() {
                    return Err(Error::InvalidPolicy(format!(
                        "TupleToUserset references non-existent tuple relation '{}' in resource '{}'",
                        tuple_relation, resource_name
                    )));
                }
                let _ = computed_relation;
                Ok(())
            }
            RelationExpression::FixedTargetUserset {
                target_resource,
                target_object_id,
                computed_relation,
            } => {
                if target_resource.is_empty() || target_object_id.is_empty() {
                    return Err(Error::InvalidPolicy(format!(
                        "FixedTargetUserset in resource '{}' names an empty target",
                        resource_name
                    )));
                }
                if self
                    .get_relation(target_resource, computed_relation)
                    .is_none()
                {
                    return Err(Error::InvalidPolicy(format!(
                        "FixedTargetUserset references non-existent relation '{}' in resource '{}'",
                        computed_relation, target_resource
                    )));
                }
                Ok(())
            }
            RelationExpression::Union(exprs) => {
                for e in exprs {
                    self.validate_expression(resource_name, e)?;
                }
                Ok(())
            }
            RelationExpression::Intersection(exprs) => {
                for e in exprs {
                    self.validate_expression(resource_name, e)?;
                }
                Ok(())
            }
            RelationExpression::Difference { base, subtract } => {
                self.validate_expression(resource_name, base)?;
                self.validate_expression(resource_name, subtract)?;
                Ok(())
            }
        }
    }
}

impl Relationship {
    /// Validate this relationship against a policy.
    pub fn validate(&self, policy: &Policy) -> Result<()> {
        use super::subject::Subject;

        let is_actor = |resource: &str| {
            policy
                .actor
                .as_ref()
                .is_some_and(|actor| actor.name == resource)
        };
        if is_actor(&self.resource) && crate::did::Did::new(&self.object_id).is_err() {
            return Err(Error::InvalidPolicy("actor object must be a DID".into()));
        }
        if let Subject::EntitySet {
            resource,
            object_id,
            ..
        } = &self.subject
        {
            if is_actor(resource) && crate::did::Did::new(object_id).is_err() {
                return Err(Error::InvalidPolicy("actor subject must be a DID".into()));
            }
        }

        let relation_def = policy
            .get_relation(&self.resource, &self.relation)
            .ok_or_else(|| Error::RelationNotFound {
                resource: self.resource.clone(),
                relation: self.relation.clone(),
            })?;

        if let Subject::EntitySet {
            resource, relation, ..
        } = &self.subject
        {
            let reference_exists = if relation.is_empty() {
                // Object-edge (cross-object / TTU target): the subject names an
                // object of `resource` and carries no subject relation, so the
                // referenced *resource* is what must be declared.
                policy.get_resource(resource).is_some()
            } else {
                // Userset: the subject names objects via `resource#relation`, so
                // that relation must be declared.
                policy.get_relation(resource, relation).is_some()
            };
            if !reference_exists {
                return Err(Error::InvalidEntitySetReference {
                    resource: resource.clone(),
                    relation: relation.clone(),
                });
            }
        }

        let terminal_actor = match &self.subject {
            Subject::EntitySet {
                resource,
                object_id,
                relation,
            } if is_actor(resource) && relation.is_empty() => Some(Subject::Entity(
                crate::did::Did::new(object_id)
                    .map_err(|error| Error::InvalidPolicy(error.to_string()))?,
            )),
            _ => None,
        };
        if let Some(restriction) = &relation_def.subject_restriction {
            restriction
                .satisfies(terminal_actor.as_ref().unwrap_or(&self.subject))
                .map_err(|msg| Error::SubjectRestrictionViolation {
                    message: format!(
                        "relation '{}' on resource '{}': {}",
                        self.relation, self.resource, msg
                    ),
                })?;
        }

        Ok(())
    }
}

#[cfg(test)]
#[path = "policy_tests.rs"]
mod tests;
