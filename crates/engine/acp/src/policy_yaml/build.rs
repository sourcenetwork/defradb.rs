//! The zanzibar policy the permission engine reads, built from a document
//! policy acp.rs read (`crate::policy_text`). It serves the tuple view
//! until queries evaluate with acp.rs.

use acp_rs::domain::{
    CreateRule, Expression, Policy as DocumentPolicy, Relation as DocumentRelation, Restriction,
    Specification,
};
use sha2::{Digest, Sha256};
use zanzibar::{
    Policy, PolicySpecification, Relation, RelationExpression, Resource, SubjectRestriction,
};

/// A Go-style policy ID of `policy` and `counter`, as Go's `acp_core`
/// derives one: SHA-256 over the name and the sorted resources, relations
/// and permissions with their expressions, hashed again with the counter.
/// A present `create` or `weak_create` is hashed too. A published policy's
/// ID is derived from its genesis instead (`defra.acp.policy_store.genesis`).
pub fn generate_policy_id(policy: &DocumentPolicy, counter: u64) -> String {
    let mut inner = Sha256::new();
    inner.update(policy.name.as_bytes());
    let mut resources: Vec<_> = policy.resources.iter().collect();
    resources.sort_by(|a, b| a.name.cmp(&b.name));
    for resource in resources {
        inner.update(resource.name.as_str().as_bytes());
        let mut relations: Vec<_> = resource.relations.iter().collect();
        relations.sort_by(|a, b| a.name.cmp(&b.name));
        for relation in relations {
            inner.update(relation.name.as_str().as_bytes());
        }
        let mut permissions: Vec<_> = resource.permissions.iter().collect();
        permissions.sort_by(|a, b| a.name.cmp(&b.name));
        for permission in permissions {
            inner.update(permission.name.as_str().as_bytes());
            if let Some(expression) = &permission.expression {
                inner.update(expression.to_string().as_bytes());
            }
        }
        if let Some(create) = &resource.collection.create {
            inner.update(b"collection.create");
            inner.update(create_text(create).as_bytes());
        }
        if let Some(weak) = &resource.collection.weak_create {
            inner.update(b"collection.weak_create");
            inner.update(create_text(weak).as_bytes());
        }
    }
    let mut outer = Sha256::new();
    outer.update(inner.finalize());
    outer.update(counter.to_string().as_bytes());
    outer
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn create_text(rule: &CreateRule) -> String {
    match rule {
        CreateRule::All => "*".to_owned(),
        CreateRule::Expression(expression) => expression.to_string(),
    }
}

/// The zanzibar policy of `policy`, with the Go-style ID of `counter`. Every
/// resource gets the `owner` relation, every permission is joined to
/// `owner`, and `read` to the resource's `update` and `finalize`, which
/// imply it (`relationship_log::implied_by`).
///
/// # Errors
/// What zanzibar's own validation of the built policy refuses.
pub fn build_policy(policy: &DocumentPolicy, counter: u64) -> crate::Result<Policy> {
    let resources = policy
        .resources
        .iter()
        .map(|resource| {
            let mut relations = vec![Relation::direct("owner")];
            relations.extend(resource.relations.iter().map(relation));
            for permission in &resource.permissions {
                let owner = RelationExpression::computed_userset("owner");
                let mut expression = match &permission.expression {
                    None => owner,
                    Some(expression) => RelationExpression::Union(vec![owner, convert(expression)]),
                };
                if permission.name.as_str() == relationship_log::READ {
                    for implied in relationship_log::implied_by(relationship_log::READ) {
                        if resource
                            .permissions
                            .iter()
                            .any(|p| p.name.as_str() == *implied)
                        {
                            expression = RelationExpression::Union(vec![
                                expression,
                                RelationExpression::computed_userset(*implied),
                            ]);
                        }
                    }
                }
                let mut built = Relation::computed(permission.name.as_str(), expression);
                built.description = permission.doc.clone();
                relations.push(built);
            }
            Resource {
                name: resource.name.to_string(),
                description: resource.doc.clone(),
                relations,
                collection_create: resource.collection.create.as_ref().map(create_text),
                collection_weak_create: resource.collection.weak_create.as_ref().map(create_text),
            }
        })
        .collect();
    let built = Policy {
        id: generate_policy_id(policy, counter),
        name: policy.name.clone(),
        resources,
        attributes: policy.attributes.clone(),
        description: policy.description.clone(),
        actor: Some(Resource {
            name: "actor".into(),
            description: String::new(),
            collection_create: None,
            collection_weak_create: None,
            relations: Vec::new(),
        }),
        specification: if policy.spec == Specification::Defra {
            PolicySpecification::Defra
        } else {
            PolicySpecification::None
        },
    };
    built
        .validate()
        .map_err(|error| crate::error::Error::InvalidPolicy(error.to_string()))?;
    Ok(built)
}

fn relation(declared: &DocumentRelation) -> Relation {
    let mut relation = Relation::direct(declared.name.as_str());
    relation.description = declared.doc.clone();
    relation.manages = declared.manages.iter().map(ToString::to_string).collect();
    let mut restrictions: Vec<SubjectRestriction> = declared
        .types
        .iter()
        .map(|restriction| match restriction {
            Restriction::Actor => SubjectRestriction::Actor,
            Restriction::Object(resource) => SubjectRestriction::EntitySet {
                resource: resource.to_string(),
                relation: String::new(),
            },
            Restriction::ActorSet { resource, relation } => SubjectRestriction::EntitySet {
                resource: resource.to_string(),
                relation: relation.to_string(),
            },
            Restriction::Any => SubjectRestriction::Any,
        })
        .collect();
    relation.subject_restriction = match restrictions.len() {
        0 => None,
        1 => restrictions.pop(),
        _ => Some(SubjectRestriction::AnyOf(restrictions)),
    };
    relation
}

/// `expression` as zanzibar's parser builds it: a chain of one operator
/// is one list.
fn convert(expression: &Expression) -> RelationExpression {
    match expression {
        Expression::ComputedUserset(name) => RelationExpression::computed_userset(name.as_str()),
        Expression::TupleToUserset { tupleset, computed } => {
            RelationExpression::tuple_to_userset(tupleset.as_str(), computed.as_str())
        }
        Expression::Union(left, right) => {
            RelationExpression::Union(flattened(left, right, |e| match e {
                RelationExpression::Union(terms) => Ok(terms),
                other => Err(other),
            }))
        }
        Expression::Intersection(left, right) => {
            RelationExpression::Intersection(flattened(left, right, |e| match e {
                RelationExpression::Intersection(terms) => Ok(terms),
                other => Err(other),
            }))
        }
        Expression::Difference(left, right) => {
            RelationExpression::difference(convert(left), convert(right))
        }
    }
}

fn flattened<F>(left: &Expression, right: &Expression, split: F) -> Vec<RelationExpression>
where
    F: Fn(RelationExpression) -> Result<Vec<RelationExpression>, RelationExpression>,
{
    let mut terms = Vec::new();
    for side in [left, right] {
        match split(convert(side)) {
            Ok(inner) => terms.extend(inner),
            Err(single) => terms.push(single),
        }
    }
    terms
}
