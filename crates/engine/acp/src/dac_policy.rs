//! The record of a DAC policy the node holds: its ID and its genesis text,
//! read as acp.rs reads it ([`crate::policy_text`]). What a collection, the
//! create path and the relationship client look up in a policy (a resource,
//! a relation's types, its managers) is read from acp.rs's policy as the
//! author wrote it; no rule is applied here.

use std::sync::Arc;

use acp_rs::domain::{CreateRule, Relation, Resource, Restriction};
use serde_json::{json, Value};

use crate::policy_text::{self, Policy, PolicyRefusal};

/// One DAC policy: its ID and what its genesis says.
#[derive(Clone, Debug)]
pub struct DacPolicy {
    pub id: String,
    pub name: String,
    pub description: String,
    text: Arc<str>,
    policy: Arc<Policy>,
}

impl PartialEq for DacPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id && self.text == other.text
    }
}

impl DacPolicy {
    /// The policy `id` whose genesis is `text`.
    ///
    /// # Errors
    /// A text acp.rs does not read as a document policy.
    pub fn from_text(id: &str, text: &str) -> Result<Self, PolicyRefusal> {
        let policy = policy_text::parse(text)?;
        Ok(Self {
            id: id.to_owned(),
            name: policy.name.clone(),
            description: policy.description.clone(),
            text: Arc::from(text),
            policy: Arc::new(policy),
        })
    }

    /// The genesis text.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The policy as acp.rs read it.
    pub fn policy(&self) -> &Policy {
        &self.policy
    }

    /// The resource `name`.
    pub fn resource(&self, name: &str) -> Option<&Resource> {
        self.policy
            .resources
            .iter()
            .find(|resource| resource.name.as_str() == name)
    }

    /// The relation `relation` that `resource` declares.
    pub fn relation(&self, resource: &str, relation: &str) -> Option<&Relation> {
        self.resource(resource)?
            .relations
            .iter()
            .find(|declared| declared.name.as_str() == relation)
    }

    /// The one resource whose documents relation `relation` of `resource`
    /// links to: its types name exactly that resource and nothing else.
    pub fn link_target(&self, resource: &str, relation: &str) -> Option<&str> {
        match self.relation(resource, relation)?.types.as_slice() {
            [Restriction::Object(target)] => Some(target.as_str()),
            _ => None,
        }
    }

    /// Whether `resource`'s collection section restricts who may create.
    pub fn create_gated(&self, resource: &str) -> bool {
        self.resource(resource)
            .and_then(|resource| resource.collection.create.as_ref())
            .is_some_and(|create| !matches!(create, CreateRule::All))
    }

    /// The relations of `resource` that manage `relation`, as written.
    pub fn managers_of(&self, resource: &str, relation: &str) -> Vec<String> {
        self.resource(resource)
            .map(|resource| {
                resource
                    .relations
                    .iter()
                    .filter(|declared| declared.manages.iter().any(|m| m.as_str() == relation))
                    .map(|declared| declared.name.to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Checks that `resource` can guard a collection: it exists and declares
    /// every permission a document resource has ([`policy_text::document_resource`]).
    ///
    /// # Errors
    /// The refusal, in Go's words.
    pub fn document_resource(&self, resource: &str) -> Result<(), PolicyRefusal> {
        policy_text::document_resource(&self.id, &self.policy, resource)
    }

    /// The policy as a listing shows it: its resources, each with an `owner`
    /// relation, the relations it declares with their types and what they
    /// manage, and its permissions with their expressions as written.
    pub fn resources_json(&self) -> Value {
        Value::Array(self.policy.resources.iter().map(resource_json).collect())
    }
}

fn restriction(restriction: &Restriction) -> String {
    match restriction {
        Restriction::Actor => "actor".to_owned(),
        Restriction::Object(resource) => resource.to_string(),
        Restriction::ActorSet { resource, relation } => format!("{resource}->{relation}"),
        Restriction::Any => "*".to_owned(),
    }
}

fn create_json(rule: Option<&CreateRule>) -> Value {
    match rule {
        None => Value::Null,
        Some(CreateRule::All) => json!("*"),
        Some(CreateRule::Expression(expression)) => json!(expression.to_string()),
    }
}

fn resource_json(resource: &Resource) -> Value {
    let owner = json!({
        "name": crate::OWNER_RELATION,
        "expression": "this",
        "manages": [],
        "types": ["actor"],
    });
    let relations = resource.relations.iter().map(|relation| {
        json!({
            "name": relation.name.as_str(),
            "expression": "this",
            "manages": relation.manages.iter().map(|m| m.as_str()).collect::<Vec<_>>(),
            "types": relation.types.iter().map(restriction).collect::<Vec<_>>(),
        })
    });
    let permissions = resource.permissions.iter().map(|permission| {
        json!({
            "name": permission.name.as_str(),
            "expression": permission.expression.as_ref().map(ToString::to_string),
            "manages": [],
            "types": [],
        })
    });
    let mut shown = serde_json::Map::new();
    shown.insert("name".into(), json!(resource.name.as_str()));
    if !resource.doc.is_empty() {
        shown.insert("description".into(), json!(resource.doc));
    }
    shown.insert(
        "relations".into(),
        Value::Array(
            std::iter::once(owner)
                .chain(relations)
                .chain(permissions)
                .collect(),
        ),
    );
    for (key, rule) in [
        ("collection_create", resource.collection.create.as_ref()),
        (
            "collection_weak_create",
            resource.collection.weak_create.as_ref(),
        ),
    ] {
        if rule.is_some() {
            shown.insert(key.into(), create_json(rule));
        }
    }
    Value::Object(shown)
}
