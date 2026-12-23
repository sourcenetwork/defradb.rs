//! DefraDB's document policy language, which acp.rs holds (`acp_rs::defra`):
//! reading a policy text, the checks a policy and its revisions pass, the
//! revision the relationship log judges by, and the resource a collection
//! is linked to. Every refusal comes back as a [`PolicyRefusal`] whose text
//! is the one DefraDB shows: [`refusal_text`] is the one place acp.rs's
//! typed refusals become those texts.

use acp_rs::defra::{self, Diagnostic, Error, Rejection};
pub use acp_rs::domain::Policy;
use acp_rs::dsl::{DslError, SchemaError};
use acp_rs::ppp::PolicyError;

/// A policy text, a policy, or a revision of one, that DefraDB refuses.
#[derive(Debug, thiserror::Error)]
#[error("{text}")]
pub struct PolicyRefusal {
    text: String,
    #[source]
    source: Error,
}

impl PolicyRefusal {
    fn new(source: Error, policy: Option<&Policy>) -> Self {
        Self {
            text: refusal_text(&source, policy),
            source,
        }
    }

    /// acp.rs's refusal.
    pub fn cause(&self) -> &Error {
        &self.source
    }
}

/// `text` read as a document policy, unchecked: a policy a node already
/// holds was checked when it was published or received.
pub fn parse(text: &str) -> Result<Policy, PolicyRefusal> {
    defra::parse(text).map_err(|error| PolicyRefusal::new(error, None))
}

/// `text` read and checked as the genesis of a policy.
pub fn checked(text: &str) -> Result<Policy, PolicyRefusal> {
    let policy = parse(text)?;
    check_revision(&[], &policy)?;
    Ok(policy)
}

/// Checks `revision` as a revision following `earlier`, oldest first; with
/// none, as a genesis.
pub fn check_revision(earlier: &[&Policy], revision: &Policy) -> Result<(), PolicyRefusal> {
    defra::check_revision(earlier, revision)
        .map_err(|error| PolicyRefusal::new(error, Some(revision)))
}

/// The revision the relationship log judges by under `policy`.
pub fn management_revision(policy: &Policy) -> Result<relationship_log::Revision, PolicyRefusal> {
    defra::management_revision(policy).map_err(|error| PolicyRefusal::new(error, Some(policy)))
}

/// Checks that resource `resource` of `policy`, the policy `policy_id`,
/// can guard a collection: it exists and declares the permissions every
/// document resource has. The texts are Go's (`acp/validation.go`).
pub fn document_resource(
    policy_id: &str,
    policy: &Policy,
    resource: &str,
) -> Result<(), PolicyRefusal> {
    defra::document_resource(policy, resource).map_err(|source| {
        let text = match source.rejection() {
            Some(Rejection::NoSuchResource(_)) => format!(
                "resource does not exist on the specified policy. PolicyID: {policy_id}, ResourceName: {resource}"
            ),
            Some(Rejection::MissingPermission { permission, .. }) => {
                missing_permission_text(policy_id, resource, permission.as_str())
            }
            _ => refusal_text(&source, Some(policy)),
        };
        PolicyRefusal { text, source }
    })
}

/// The text DefraDB shows when resource `resource` of policy `policy_id`
/// lacks the required `permission`: Go's (`acp/validation.go`), and for
/// `share` and `decrypt`, which Go does not have, the fix after it.
pub fn missing_permission_text(policy_id: &str, resource: &str, permission: &str) -> String {
    let go = format!(
        "resource is missing required permission on policy. PolicyID: {policy_id}, ResourceName: {resource}, Permission: {permission}"
    );
    match defra::missing_permission_fix(permission) {
        Some(fix) => format!("{go}: {fix}"),
        None => go,
    }
}

/// The text DefraDB shows for `error`. Go's texts where DefraDB's tests and
/// requirements name them; otherwise `invalid policy: ` and acp.rs's own
/// words, without acp.rs's prefix. `policy` is the policy refused, once one
/// was read.
pub fn refusal_text(error: &Error, policy: Option<&Policy>) -> String {
    if let Some(go) = go_text(error, policy) {
        return go;
    }
    let reason = match error {
        Error::Dsl(DslError::Invalid(errors)) => joined(errors),
        Error::Invalid(errors) => joined(errors),
        Error::Model(diagnostics) => joined(diagnostics),
        other => other.to_string(),
    };
    format!("invalid policy: {reason}")
}

fn joined<T>(items: &[T]) -> String
where
    T: ToString,
{
    items
        .iter()
        .map(ToString::to_string)
        .collect::<Vec<_>>()
        .join("; ")
}

/// Go's text for the first problem `error` names, where Go has one.
fn go_text(error: &Error, policy: Option<&Policy>) -> Option<String> {
    match error {
        Error::DuplicateKey(key) => Some(format!("key \"{key}\" already set in map")),
        Error::Dsl(DslError::Invalid(errors)) => match errors.first()? {
            SchemaError::Expression { .. } => Some("token recognition error".to_owned()),
            SchemaError::EmptyCreate { resource } => Some(format!(
                "invalid policy: collection create of resource '{resource}' must not be empty: omit it or write \"*\" to let anyone create"
            )),
            _ => None,
        },
        Error::Invalid(errors) => match errors.first()? {
            PolicyError::MissingName => Some("name required".to_owned()),
            PolicyError::ReservedOwner { resource } => Some(format!(
                "invalid resource: 'owner` is a reserved relation name: rename 'owner' to a different name; attrs={{\"resource\":\"{resource}\",\"transformer\":\"Discretionary transformer\"}}; kind=BAD_INPUT"
            )),
            PolicyError::OwnerReferenced { .. } => {
                Some("permission cannot reference `owner` relation".to_owned())
            }
            _ => None,
        },
        Error::Model(diagnostics) => match diagnostics.first()? {
            Diagnostic::UnknownRelation {
                resource,
                relation,
                context,
            } if context.starts_with(&format!("{resource}.")) => {
                Some(unknown_name(policy?, resource, relation))
            }
            _ => None,
        },
        _ => None,
    }
}

/// Go's text for a permission expression of `resource` that names
/// `relation`, which the resource does not declare.
fn unknown_name(policy: &Policy, resource: &str, relation: &str) -> String {
    let elsewhere = policy.resources.iter().any(|other| {
        other.name.as_str() != resource
            && (other.relations.iter().any(|r| r.name.as_str() == relation)
                || other
                    .permissions
                    .iter()
                    .any(|p| p.name.as_str() == relation))
    });
    if elsewhere {
        "resource does not have relation".to_owned()
    } else {
        "BAD_INPUT".to_owned()
    }
}
