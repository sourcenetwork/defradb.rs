//! The checks a collection's policy binding passes when the collection is
//! added, read from the policy as acp.rs reads it ([`DacPolicy`]). The texts
//! are Go's (`acp/validation.go`) where Go has the check.

use crate::DacPolicy;

/// Whether resource `resource_name` of the policy `policy_id` can guard a
/// collection: both are named, the node holds the policy (`policy`), and
/// the resource declares every permission a document resource has.
///
/// # Errors
/// [`crate::Error::PolicyValidation`], in Go's words.
/// The refusal of a collection under a policy the node does not hold, with
/// how to bring the policy to the node.
pub fn policy_not_held(policy_id: &str) -> String {
    format!(
        "policyID specified does not exist with acp. PolicyID: {policy_id}. Bring the policy to this node first: submit the record its owner signed (defradb client acp document policy submit), or fetch it from a connected peer (defradb client p2p policy fetch --policyID {policy_id})"
    )
}

pub fn validate_resource_interface(
    policy_id: &str,
    resource_name: &str,
    policy: Option<&DacPolicy>,
) -> crate::Result<()> {
    let refused = crate::Error::PolicyValidation;
    if policy_id.is_empty() {
        return Err(refused("policyID must not be empty".to_owned()));
    }
    if resource_name.is_empty() {
        return Err(refused("resource name must not be empty".to_owned()));
    }
    let policy = policy.ok_or_else(|| refused(policy_not_held(policy_id)))?;
    policy
        .document_resource(resource_name)
        .map_err(|refusal| refused(refusal.to_string()))
}

/// Validate that relation `relation` of resource `resource_name` can bind a
/// field whose value is a document of the collection under `target_resource`.
///
/// The relation must be one the resource declares (not a permission, not
/// `owner`), and its `types` must admit exactly `target_resource`: one object
/// type with no relation, so the relationship derived from the field,
/// `<resource>:<doc>#<relation>@<target_resource>:<value>`, is the only kind
/// it holds.
///
/// # Errors
/// [`crate::Error::PolicyValidation`] naming what the binding lacks.
pub fn validate_relation_binding(
    policy: &DacPolicy,
    resource_name: &str,
    relation: &str,
    target_resource: &str,
) -> crate::Result<()> {
    let context = || {
        format!(
            "PolicyID: {}, ResourceName: {}, Relation: {}",
            policy.id, resource_name, relation
        )
    };
    if policy.resource(resource_name).is_none() {
        return Err(crate::Error::PolicyValidation(format!(
            "resource does not exist on the specified policy. PolicyID: {}, ResourceName: {}",
            policy.id, resource_name
        )));
    }
    if relation == crate::OWNER_RELATION {
        return Err(crate::Error::PolicyValidation(format!(
            "the owner relation cannot be bound to a field. {}",
            context()
        )));
    }
    if policy.relation(resource_name, relation).is_none() {
        return Err(crate::Error::PolicyValidation(format!(
            "relation does not exist on the resource. {}",
            context()
        )));
    }
    if policy.link_target(resource_name, relation) != Some(target_resource) {
        return Err(crate::Error::PolicyValidation(format!(
            "relation types must be exactly the related collection's resource. {}, Expected: {}",
            context(),
            target_resource
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy(text: &str) -> DacPolicy {
        DacPolicy::from_text("pol-1", text).unwrap()
    }

    const USERS: &str = "name: p\nresources:\n  - name: users\n    permissions:\n      - name: read\n      - name: update\n      - name: delete\n      - name: share\n      - name: decrypt\n      - name: finalize\n";

    #[test]
    fn empty_policy_id_errors() {
        let err = validate_resource_interface("", "users", None).unwrap_err();
        assert!(err.to_string().contains("policyID must not be empty"));
    }

    #[test]
    fn empty_resource_errors() {
        let err = validate_resource_interface("pol-1", "", None).unwrap_err();
        assert!(err.to_string().contains("resource name must not be empty"));
    }

    #[test]
    fn missing_policy_errors_with_go_message() {
        let err = validate_resource_interface("pol-1", "users", None).unwrap_err();
        assert!(err
            .to_string()
            .contains("policyID specified does not exist with acp. PolicyID: pol-1"));
    }

    #[test]
    fn missing_resource_errors_with_go_message() {
        let err = validate_resource_interface("pol-1", "orders", Some(&policy(USERS))).unwrap_err();
        assert!(err.to_string().contains(
            "resource does not exist on the specified policy. PolicyID: pol-1, ResourceName: orders"
        ));
    }

    #[test]
    fn a_resource_with_every_document_permission_guards_a_collection() {
        validate_resource_interface("pol-1", "users", Some(&policy(USERS))).unwrap();
    }

    #[test]
    fn missing_share_or_decrypt_names_the_fix() {
        let text = "name: p\nresources:\n  - name: users\n    permissions:\n      - name: read\n      - name: update\n      - name: delete\n      - name: decrypt\n      - name: finalize\n";
        let err = validate_resource_interface("pol-1", "users", Some(&policy(text))).unwrap_err();
        let text = err.to_string();
        assert!(
            text.contains("resource is missing required permission on policy. PolicyID: pol-1, ResourceName: users, Permission: share"),
            "{text}"
        );
        assert!(text.contains("declare it on the resource"), "{text}");
    }
}
