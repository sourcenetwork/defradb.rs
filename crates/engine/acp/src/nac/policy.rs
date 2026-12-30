//! Built-in NAC policy definition.
//!
//! The NAC policy uses the Zanzibar permission model with:
//! - `owner` relation: the node identity that enabled NAC
//! - `admin` relation: identities with admin access (can manage other relations)
//! - One permission relation for each NodePermission
//!
//! All permissions have expression: `this + owner + admin` meaning either the owner
//! or any admin can perform any operation.

use super::permission::NodePermission;
use zanzibar::{Policy, Relation, RelationExpression, Resource};

/// The fixed policy ID for the NAC policy.
pub const NODE_POLICY_ID: &str = "defra-nac-policy";

/// The fixed resource name for node operations.
pub const NODE_RESOURCE_NAME: &str = "node";

/// Relation names for NAC.
pub const OWNER_RELATION: &str = "owner";
pub const ADMIN_RELATION: &str = "admin";

/// The resource name a collection's own access-control object carries.
pub const COLLECTION_RESOURCE_NAME: &str = "collection";

/// The two relations a collection object carries: `owner`, written by the add
/// alone, and `reader`, which the owner or a node admin grants.
pub const COLLECTION_OWNER_RELATION: &str = "owner";
pub const COLLECTION_READER_RELATION: &str = "reader";

/// The reads: the collection-scoped permissions a reader of the collection
/// holds besides its owner, as `defra.acp.nac_collection_scope.reader_permissions`
/// lists them.
const READS: &[NodePermission] = &[NodePermission::CollectionGet, NodePermission::DocumentRead];

/// The collection-scoped permissions only the collection's owner holds (or
/// the same permission on the node): the index listings, the document
/// writes and the schema operations.
const OWNER_ONLY: &[NodePermission] = &[
    NodePermission::IndexList,
    NodePermission::EncryptedIndexList,
    NodePermission::DocumentUpdate,
    NodePermission::DocumentDelete,
    NodePermission::CollectionPatch,
    NodePermission::IndexCreate,
    NodePermission::IndexDelete,
    NodePermission::EncryptedIndexAdd,
    NodePermission::EncryptedIndexDelete,
    NodePermission::MigrationSet,
    NodePermission::CollectionTruncate,
];

/// The collection relations (besides the owner and the node arm) that hold
/// `permission` on a collection, or `None` when it is node-wide. A reader
/// holds the reads; every other scoped permission is the owner's alone. A
/// later relation (a `writer` holding the document writes, say) is one more
/// entry in the lists this returns.
fn collection_holders(permission: NodePermission) -> Option<&'static [&'static str]> {
    const READERS: &[&str] = &[COLLECTION_READER_RELATION];
    if READS.contains(&permission) {
        Some(READERS)
    } else if OWNER_ONLY.contains(&permission) {
        Some(&[])
    } else {
        None
    }
}

/// Every collection-scoped permission, the reads first, so a caller can
/// iterate them.
pub fn collection_scoped_permissions() -> impl Iterator<Item = NodePermission> {
    READS.iter().chain(OWNER_ONLY.iter()).copied()
}

/// Create the `collection` resource of the NAC policy: the two direct
/// relations, and one computed relation per collection-scoped permission.
///
/// Each permission's expression is a union with the fixed-target arrow to the
/// same permission on the node object first, then the collection's `owner`,
/// then the other relations that hold it. The arrow names the node, so a node-wide grant
/// works on every collection with no parent tuple stored (Lean
/// `one_parent_tuple_arrow`); the object ID is
/// [`NODE_OBJECT_ID`](crate::nac::NODE_OBJECT_ID). The node arm comes first
/// because a union short-circuits on its first yes: an identity holding the
/// node-wide permission is answered without reading any relation on the
/// collection, which is the order `CollectionOwnership.tla` and
/// `NacCollectionScope.lean` (`checkOrdered`) model.
pub fn create_collection_resource() -> Resource {
    let mut resource = Resource::new(COLLECTION_RESOURCE_NAME)
        .with_relation(Relation::direct(COLLECTION_OWNER_RELATION))
        .with_relation(Relation::direct(COLLECTION_READER_RELATION));

    for permission in collection_scoped_permissions() {
        let Some(holders) = collection_holders(permission) else {
            continue;
        };
        let mut arms = Vec::with_capacity(holders.len() + 2);
        // Node arm first: a node-wide grant short-circuits the union.
        arms.push(RelationExpression::fixed_target_userset(
            NODE_RESOURCE_NAME,
            super::NODE_OBJECT_ID,
            permission.as_str(),
        ));
        arms.push(RelationExpression::computed_userset(
            COLLECTION_OWNER_RELATION,
        ));
        for relation in holders {
            arms.push(RelationExpression::computed_userset(*relation));
        }
        resource = resource.with_relation(Relation::computed(
            permission.as_str(),
            RelationExpression::union(arms),
        ));
    }

    resource
}

/// Create the built-in NAC policy.
///
/// This policy defines:
/// - `owner`: Direct relation for the node identity
/// - `admin`: Computed relation (owner + direct admin), can manage all non-owner relations
/// - All node permissions with expression `this + owner + admin`
/// - A `collection` resource (see [`create_collection_resource`]) whose
///   collection-scoped permissions also read the node arm through a
///   fixed-target arrow
///
/// The admin relation has `manages` set to all permission relation names,
/// allowing admins to grant/revoke any permission (except owner).
pub fn create_node_policy() -> Policy {
    let mut resource = Resource::new(NODE_RESOURCE_NAME)
        // Owner is a direct relation (the node identity)
        .with_relation(Relation::direct(OWNER_RELATION));

    // Collect all permission names for the admin's manages list
    let permission_names: Vec<String> = NodePermission::all()
        .iter()
        .map(|p| p.as_str().to_string())
        .collect();

    // Admin relation: owner + direct admins
    // Admin can manage all permission relations
    let admin_relation = Relation::computed(
        ADMIN_RELATION,
        RelationExpression::union(vec![
            RelationExpression::this(),
            RelationExpression::computed_userset(OWNER_RELATION),
        ]),
    )
    .with_manages(permission_names);

    resource = resource.with_relation(admin_relation);

    // Add a relation for each node permission.
    // Each permission accepts a direct grant, the owner, or an admin.
    for perm in NodePermission::all() {
        let perm_relation = Relation::computed(
            perm.as_str(),
            RelationExpression::union(vec![
                RelationExpression::this(),
                RelationExpression::computed_userset(OWNER_RELATION),
                RelationExpression::computed_userset(ADMIN_RELATION),
            ]),
        );
        resource = resource.with_relation(perm_relation);
    }

    Policy::new(NODE_POLICY_ID, "Node Access Control Policy")
        .with_resource(resource)
        .with_resource(create_collection_resource())
}

/// Valid NAC relation names (from the NAC policy).
pub const VALID_NAC_RELATIONS: &[&str] = &["owner", "admin"];

/// Check if a relation name is valid in the NAC policy.
pub fn is_valid_nac_relation(relation: &str) -> bool {
    VALID_NAC_RELATIONS.contains(&relation) || NodePermission::parse(relation).is_some()
}

/// Validate the NAC policy is correctly configured.
///
/// This is a sanity check to ensure the policy has all expected relations.
pub fn validate_node_policy(policy: &Policy) -> crate::Result<()> {
    validate_node_policy_detail(policy).map_err(crate::Error::PolicyValidation)
}

fn validate_node_policy_detail(policy: &Policy) -> Result<(), String> {
    let resource = policy
        .get_resource(NODE_RESOURCE_NAME)
        .ok_or_else(|| format!("missing resource '{}'", NODE_RESOURCE_NAME))?;

    // Check owner relation
    if resource.get_relation(OWNER_RELATION).is_none() {
        return Err(format!("missing '{}' relation", OWNER_RELATION));
    }

    // Check admin relation
    if resource.get_relation(ADMIN_RELATION).is_none() {
        return Err(format!("missing '{}' relation", ADMIN_RELATION));
    }

    // Check all permission relations
    for perm in NodePermission::all() {
        if resource.get_relation(perm.as_str()).is_none() {
            return Err(format!("missing permission relation '{}'", perm.as_str()));
        }
    }

    validate_collection_resource(policy)
}

/// Validate a stored NAC policy body as one this build or an older one wrote:
/// under the fixed ID, with no actor and no resource besides `node` and
/// `collection`, each declared once, a `node` resource holding `owner` and
/// `admin` and only relations a build could have declared (`owner`, `admin`,
/// or a permission name), each declared once with the expression a build gave
/// it and no subject restriction, no `create` rule on `node`, and an `admin`
/// that manages exactly the permission relations the body declares, in their
/// order, as every build wrote it. A body with a `collection` resource must be
/// exactly the body this build writes: no older build wrote that resource, so
/// there is nothing to upgrade from.
/// A body from an older build may lack the permissions and the `collection`
/// resource this build adds — that is what the startup upgrade rewrites — but
/// it can never have been written by a defradb node if it fails these checks,
/// so accepting it would mean silently replacing something that is not ours.
pub fn validate_stored_node_policy(policy: &Policy) -> crate::Result<()> {
    stored_node_policy_refusal(policy).map_err(crate::Error::InvalidPolicy)
}

/// Why [`validate_stored_node_policy`] refuses `policy`, in words.
fn stored_node_policy_refusal(policy: &Policy) -> Result<(), String> {
    if policy.id != NODE_POLICY_ID {
        return Err(format!(
            "stored NAC policy has ID '{}', expected '{}'",
            policy.id, NODE_POLICY_ID
        ));
    }
    if policy.actor.is_some() {
        return Err("stored NAC policy declares an actor resource".into());
    }
    if let Some(other) = policy.resources.iter().find(|resource| {
        ![NODE_RESOURCE_NAME, COLLECTION_RESOURCE_NAME].contains(&resource.name.as_str())
    }) {
        return Err(format!(
            "stored NAC policy declares the resource '{}', which no defradb build writes",
            other.name
        ));
    }
    // Every lookup reads the first resource or relation of a name, so a
    // repeated one would go unchecked; no build writes one.
    if let Some(repeated) = first_repeated(policy.resources.iter().map(|r| r.name.as_str())) {
        return Err(format!(
            "stored NAC policy declares the resource '{repeated}' more than once"
        ));
    }
    let resource = policy
        .get_resource(NODE_RESOURCE_NAME)
        .ok_or_else(|| format!("stored NAC policy has no '{NODE_RESOURCE_NAME}' resource"))?;
    if let Some(repeated) = first_repeated(resource.relations.iter().map(|r| r.name.as_str())) {
        return Err(format!(
            "stored NAC policy declares '{repeated}' on '{NODE_RESOURCE_NAME}' more than once"
        ));
    }
    if resource.collection_create.is_some() {
        return Err(format!(
            "stored NAC policy gives '{NODE_RESOURCE_NAME}' a create rule, which no defradb build \
             writes"
        ));
    }
    for relation in [OWNER_RELATION, ADMIN_RELATION] {
        if resource.get_relation(relation).is_none() {
            return Err(format!(
                "stored NAC policy has no '{relation}' relation on '{NODE_RESOURCE_NAME}'"
            ));
        }
    }
    for relation in &resource.relations {
        let written = if relation.name == OWNER_RELATION {
            relation.expression == RelationExpression::this() && relation.manages.is_empty()
        } else if relation.name == ADMIN_RELATION {
            // Its `manages` list is checked below, against the permissions.
            relation.expression
                == RelationExpression::union(vec![
                    RelationExpression::this(),
                    RelationExpression::computed_userset(OWNER_RELATION),
                ])
        } else if NodePermission::parse(&relation.name).is_some() {
            stored_permission_expression(&relation.expression) && relation.manages.is_empty()
        } else {
            return Err(format!(
                "stored NAC policy declares '{}' on '{}', which no defradb build writes",
                relation.name, NODE_RESOURCE_NAME
            ));
        };
        if !written {
            return Err(format!(
                "stored NAC policy gives '{}' on '{}' an expression or managed relations no \
                 defradb build writes",
                relation.name, NODE_RESOURCE_NAME
            ));
        }
        if relation.subject_restriction.is_some() {
            return Err(format!(
                "stored NAC policy restricts the subjects of '{}' on '{}', which no defradb \
                 build does; found {:?}",
                relation.name, NODE_RESOURCE_NAME, relation.subject_restriction
            ));
        }
    }
    // Every build filled `admin.manages` from the same permission list it
    // declared the permission relations from, so the two match name for name.
    let permissions: Vec<&str> = resource
        .relations
        .iter()
        .map(|relation| relation.name.as_str())
        .filter(|name| NodePermission::parse(name).is_some())
        .collect();
    let managed = &resource
        .get_relation(ADMIN_RELATION)
        .ok_or_else(|| format!("stored NAC policy has no '{ADMIN_RELATION}' relation"))?
        .manages;
    if !managed
        .iter()
        .map(String::as_str)
        .eq(permissions.iter().copied())
    {
        return Err(format!(
            "stored NAC policy gives '{ADMIN_RELATION}' on '{NODE_RESOURCE_NAME}' the managed \
             relations {managed:?}; every defradb build writes the permission relations it \
             declares, {permissions:?}"
        ));
    }
    if policy.get_resource(COLLECTION_RESOURCE_NAME).is_some() {
        validate_collection_resource(policy)
            .map_err(|error| format!("stored NAC policy: {error}"))?;
        // Only builds since the `collection` resource write it, each this
        // build's body less the node permissions added after it. A body with
        // the resource is one of those or none at all: an older `node`
        // resource beside it, or a `create` rule on it, is no body a build
        // wrote. `upgrade_policy` rewrites an older one of them.
        let written = (0..=ADDED_SINCE_COLLECTION_RESOURCE.len())
            .any(|kept| *policy == node_policy_without(&ADDED_SINCE_COLLECTION_RESOURCE[kept..]));
        if !written {
            return Err(format!(
                "stored NAC policy declares the '{COLLECTION_RESOURCE_NAME}' resource but is \
                 not the body this build or an older one with it writes"
            ));
        }
    }
    Ok(())
}

/// The node permissions added after the `collection` resource, oldest first:
/// a build that had the resource wrote [`create_node_policy`] less a newest
/// run of them. Add each new node permission here.
const ADDED_SINCE_COLLECTION_RESOURCE: &[NodePermission] = &[
    NodePermission::BackupExport,
    NodePermission::BackupImport,
    NodePermission::BackupStore,
    NodePermission::ViewList,
];

/// [`create_node_policy`] without the node permissions in `dropped`.
fn node_policy_without(dropped: &[NodePermission]) -> Policy {
    let mut policy = create_node_policy();
    let kept = |name: &str| !dropped.iter().any(|permission| permission.as_str() == name);
    for resource in &mut policy.resources {
        if resource.name != NODE_RESOURCE_NAME {
            continue;
        }
        resource.relations.retain(|relation| kept(&relation.name));
        for relation in &mut resource.relations {
            relation.manages.retain(|managed| kept(managed));
        }
    }
    policy
}

/// Whether `expression` is one a build gave a node permission: `owner +
/// admin` before direct grants existed, `this + owner + admin` since.
fn stored_permission_expression(expression: &RelationExpression) -> bool {
    let owner_and_admin = [
        RelationExpression::computed_userset(OWNER_RELATION),
        RelationExpression::computed_userset(ADMIN_RELATION),
    ];
    let RelationExpression::Union(arms) = expression else {
        return false;
    };
    match arms.split_first() {
        Some((RelationExpression::This, rest)) => rest == owner_and_admin,
        _ => arms.as_slice() == owner_and_admin,
    }
}

/// The first name `names` yields twice, if any.
fn first_repeated<'a, I>(names: I) -> Option<&'a str>
where
    I: Iterator<Item = &'a str>,
{
    let mut seen = Vec::new();
    for name in names {
        if seen.contains(&name) {
            return Some(name);
        }
        seen.push(name);
    }
    None
}

/// Validate the policy's `collection` resource: its two direct relations and,
/// for each collection-scoped permission, a union with exactly the node arm,
/// the owner and the other relations that hold it, in that order. An extra
/// arm (a reader on `patch-collection`, say) or a missing one is refused, so
/// validation pins the authority the requirements give each relation rather than merely
/// requiring some node arm somewhere. No collection relation is declared
/// twice, manages another or restricts its subjects: this build writes each
/// once, with an empty `manages` list and no subject restriction.
fn validate_collection_resource(policy: &Policy) -> Result<(), String> {
    let resource = policy
        .get_resource(COLLECTION_RESOURCE_NAME)
        .ok_or_else(|| format!("missing resource '{}'", COLLECTION_RESOURCE_NAME))?;

    for relation in [COLLECTION_OWNER_RELATION, COLLECTION_READER_RELATION] {
        match resource.get_relation(relation) {
            Some(declared) if declared.expression == RelationExpression::This => {}
            Some(_) => {
                return Err(format!(
                    "collection relation '{}' must be a direct relation",
                    relation
                ))
            }
            None => return Err(format!("missing collection relation '{}'", relation)),
        }
    }

    // Only the two direct relations and the scoped permissions may be
    // declared, each once: a node-wide permission placed here would be an
    // authority the requirements never give a collection, and a repeat would
    // go unchecked, since every lookup reads the first. None of them manages
    // a relation or restricts its subjects.
    if let Some(repeated) = first_repeated(resource.relations.iter().map(|r| r.name.as_str())) {
        return Err(format!(
            "collection resource declares '{repeated}' more than once"
        ));
    }
    for relation in &resource.relations {
        let known = [COLLECTION_OWNER_RELATION, COLLECTION_READER_RELATION]
            .contains(&relation.name.as_str())
            || collection_scoped_permissions()
                .any(|permission| permission.as_str() == relation.name);
        if !known {
            return Err(format!(
                "collection resource declares '{}', which is not a collection relation",
                relation.name
            ));
        }
        if !relation.manages.is_empty() {
            return Err(format!(
                "collection relation '{}' must manage no relation; found {:?}",
                relation.name, relation.manages
            ));
        }
        if relation.subject_restriction.is_some() {
            return Err(format!(
                "collection relation '{}' must restrict no subject; found {:?}",
                relation.name, relation.subject_restriction
            ));
        }
    }

    for permission in collection_scoped_permissions() {
        let Some(declared) = resource.get_relation(permission.as_str()) else {
            return Err(format!(
                "missing collection permission relation '{}'",
                permission.as_str()
            ));
        };
        let RelationExpression::Union(arms) = &declared.expression else {
            return Err(format!(
                "collection permission '{}' must be a union expression",
                permission.as_str()
            ));
        };
        let mut expected: Vec<RelationExpression> = vec![RelationExpression::fixed_target_userset(
            NODE_RESOURCE_NAME,
            super::NODE_OBJECT_ID,
            permission.as_str(),
        )];
        expected.push(RelationExpression::computed_userset(
            COLLECTION_OWNER_RELATION,
        ));
        let Some(holders) = collection_holders(permission) else {
            return Err(format!(
                "collection permission '{}' is not collection-scoped",
                permission.as_str()
            ));
        };
        for relation in holders {
            expected.push(RelationExpression::computed_userset(*relation));
        }
        if arms.as_slice() != expected.as_slice() {
            return Err(format!(
                "collection permission '{}' must be the union of its node arm, \
                 the owner and its relations {:?}, in that order; found {:?}",
                permission.as_str(),
                holders,
                arms
            ));
        }
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A change made to one relation of a policy body.
    trait RelationEdit: Fn(&mut Relation) {}

    impl<Edit> RelationEdit for Edit where Edit: Fn(&mut Relation) {}

    #[test]
    fn test_create_node_policy() {
        let policy = create_node_policy();

        assert_eq!(policy.id, NODE_POLICY_ID);
        assert_eq!(policy.name, "Node Access Control Policy");

        let resource = policy.get_resource(NODE_RESOURCE_NAME).unwrap();

        // Owner and admin plus one relation per permission.
        assert_eq!(resource.relations.len(), NodePermission::all().len() + 2);
    }

    /// The first build with the `collection` resource had 52 node permissions,
    /// so every one past them is listed as added since. One left out makes a
    /// node with an older stored policy fail to start.
    #[test]
    fn every_later_permission_is_listed_as_added_since() {
        assert_eq!(
            NodePermission::all().len() - ADDED_SINCE_COLLECTION_RESOURCE.len(),
            52,
            "add a new node permission to ADDED_SINCE_COLLECTION_RESOURCE, last"
        );
    }

    #[test]
    fn test_validate_node_policy() {
        let policy = create_node_policy();
        assert!(validate_node_policy(&policy).is_ok());
    }

    #[test]
    fn test_node_policy_has_owner() {
        let policy = create_node_policy();
        let resource = policy.get_resource(NODE_RESOURCE_NAME).unwrap();
        assert!(resource.get_relation(OWNER_RELATION).is_some());
    }

    #[test]
    fn test_node_policy_has_admin() {
        let policy = create_node_policy();
        let resource = policy.get_resource(NODE_RESOURCE_NAME).unwrap();
        let admin = resource.get_relation(ADMIN_RELATION).unwrap();

        assert_eq!(admin.manages.len(), NodePermission::all().len());
    }

    #[test]
    fn test_node_policy_has_all_permissions() {
        let policy = create_node_policy();
        let resource = policy.get_resource(NODE_RESOURCE_NAME).unwrap();

        for perm in NodePermission::all() {
            assert!(
                resource.get_relation(perm.as_str()).is_some(),
                "missing relation for {}",
                perm.as_str()
            );
        }
    }

    #[test]
    fn test_permission_expressions_include_owner() {
        let policy = create_node_policy();
        let resource = policy.get_resource(NODE_RESOURCE_NAME).unwrap();

        for perm in NodePermission::all() {
            let relation = resource.get_relation(perm.as_str()).unwrap();

            // Each permission should be a union including owner
            match &relation.expression {
                RelationExpression::Union(exprs) => {
                    let has_owner = exprs.iter().any(|e| {
                        matches!(e, RelationExpression::ComputedUserset { relation } if relation == OWNER_RELATION)
                    });
                    assert!(has_owner, "permission {} missing owner", perm.as_str());
                }
                _ => panic!("permission {} should be union expression", perm.as_str()),
            }
        }
    }

    #[test]
    fn the_collection_resource_has_only_the_owner_and_reader_relations() {
        let policy = create_node_policy();
        let resource = policy.get_resource(COLLECTION_RESOURCE_NAME).unwrap();
        for relation in ["owner", "reader"] {
            let declared = resource.get_relation(relation).unwrap();
            assert_eq!(declared.expression, RelationExpression::This);
        }
        // `writer` and `manager` are dropped for now.
        for dropped in ["writer", "manager"] {
            assert!(
                resource.get_relation(dropped).is_none(),
                "the collection resource declares no '{dropped}'"
            );
        }
    }

    /// Every collection-scoped permission's expression is exactly the node
    /// arm, the owner and the relations that hold it, in that order — no more,
    /// no less, so a reader holds the reads alone and a node-wide grant
    /// short-circuits before any collection relation is read.
    #[test]
    fn collection_permissions_are_the_node_arm_then_owner_then_their_holders() {
        let policy = create_node_policy();
        let resource = policy.get_resource(COLLECTION_RESOURCE_NAME).unwrap();

        let holders_of = |permission: NodePermission| -> Vec<&'static str> {
            match permission {
                NodePermission::CollectionGet | NodePermission::DocumentRead => vec!["reader"],
                NodePermission::IndexList
                | NodePermission::EncryptedIndexList
                | NodePermission::DocumentUpdate
                | NodePermission::DocumentDelete
                | NodePermission::CollectionPatch
                | NodePermission::IndexCreate
                | NodePermission::IndexDelete
                | NodePermission::EncryptedIndexAdd
                | NodePermission::EncryptedIndexDelete
                | NodePermission::MigrationSet
                | NodePermission::CollectionTruncate => vec![],
                other => panic!("{other} is not collection-scoped"),
            }
        };

        let mut scoped = Vec::new();
        for permission in collection_scoped_permissions() {
            scoped.push(permission);
            let declared = resource.get_relation(permission.as_str()).unwrap();
            let RelationExpression::Union(arms) = &declared.expression else {
                panic!("{} is not a union", permission.as_str());
            };

            let mut expected: Vec<RelationExpression> = vec![
                // The node arm is first, as the models order it.
                RelationExpression::fixed_target_userset(
                    NODE_RESOURCE_NAME,
                    crate::nac::NODE_OBJECT_ID,
                    permission.as_str(),
                ),
                RelationExpression::computed_userset(COLLECTION_OWNER_RELATION),
            ];
            for relation in holders_of(permission) {
                expected.push(RelationExpression::computed_userset(relation));
            }
            assert_eq!(
                arms,
                &expected,
                "{} must be its node arm, the owner and its holders, in order",
                permission.as_str()
            );
        }
        // Nothing node-wide may be declared on the collection: the exact set
        // of relations is the two direct ones and the scoped permissions.
        let expected: std::collections::BTreeSet<&str> =
            [COLLECTION_OWNER_RELATION, COLLECTION_READER_RELATION]
                .into_iter()
                .chain(scoped.iter().map(|permission| permission.as_str()))
                .collect();
        let declared: std::collections::BTreeSet<&str> = resource
            .relations
            .iter()
            .map(|relation| relation.name.as_str())
            .collect();
        assert_eq!(
            declared, expected,
            "the collection resource must declare no extra relation"
        );

        // The exact set the requirement lists, and no node-wide permission.
        assert_eq!(
            scoped,
            vec![
                NodePermission::CollectionGet,
                NodePermission::DocumentRead,
                NodePermission::IndexList,
                NodePermission::EncryptedIndexList,
                NodePermission::DocumentUpdate,
                NodePermission::DocumentDelete,
                NodePermission::CollectionPatch,
                NodePermission::IndexCreate,
                NodePermission::IndexDelete,
                NodePermission::EncryptedIndexAdd,
                NodePermission::EncryptedIndexDelete,
                NodePermission::MigrationSet,
                NodePermission::CollectionTruncate,
            ]
        );
        for node_wide in [
            NodePermission::CollectionCreate,
            NodePermission::ViewAdd,
            NodePermission::ViewRefresh,
            NodePermission::ViewGc,
            NodePermission::ViewList,
            NodePermission::EncryptedIndexListAll,
            NodePermission::P2pCollectionAdd,
        ] {
            assert!(
                resource.get_relation(node_wide.as_str()).is_none(),
                "{} is node-wide and must not be on the collection",
                node_wide.as_str()
            );
        }
    }

    /// The validator pins each permission's holders: a collection permission
    /// that also grants a relation that does not hold it is refused, so
    /// validation cannot pass an over-granting body.
    #[test]
    fn validate_refuses_a_collection_permission_with_an_extra_arm() {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name != COLLECTION_RESOURCE_NAME {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == NodePermission::CollectionPatch.as_str() {
                    let RelationExpression::Union(arms) = &mut relation.expression else {
                        panic!("patch-collection is a union");
                    };
                    // A reader may now patch the collection: too much authority.
                    arms.push(RelationExpression::computed_userset(
                        COLLECTION_READER_RELATION,
                    ));
                }
            }
        }
        let error = validate_node_policy(&policy).unwrap_err();
        assert!(
            error.to_string().contains("CollectionPatch")
                || error.to_string().contains("patch-collection"),
            "the refusal names the offending permission: {error}"
        );
    }

    /// The validator pins the arm order: the same three arms with the node arm
    /// last are refused, because that reverses the short-circuit the models
    /// promise.
    #[test]
    fn validate_refuses_a_collection_permission_whose_node_arm_is_not_first() {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name != COLLECTION_RESOURCE_NAME {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == NodePermission::DocumentRead.as_str() {
                    let RelationExpression::Union(arms) = &mut relation.expression else {
                        panic!("read-document is a union");
                    };
                    let node_arm = arms.remove(0);
                    arms.push(node_arm);
                }
            }
        }
        let error = validate_node_policy(&policy).unwrap_err();
        assert!(
            error.to_string().contains("read-document"),
            "the refusal names the offending permission: {error}"
        );
    }

    #[test]
    fn validate_refuses_a_collection_permission_without_its_node_arm() {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name != COLLECTION_RESOURCE_NAME {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == NodePermission::DocumentRead.as_str() {
                    relation.expression = RelationExpression::union(vec![
                        RelationExpression::computed_userset(COLLECTION_OWNER_RELATION),
                        RelationExpression::computed_userset(COLLECTION_READER_RELATION),
                    ]);
                }
            }
        }
        let error = validate_node_policy(&policy).unwrap_err();
        assert!(
            error.to_string().contains("read-document"),
            "the refusal names the offending permission: {error}"
        );
    }

    /// The body a build before the `collection` resource wrote, as its
    /// `create_node_policy` built it: the `node` resource alone, without the
    /// `dropped` permissions, which that build's permission list did not
    /// have, neither as relations nor in `admin.manages`.
    fn older_body(dropped: &[NodePermission]) -> Policy {
        let dropped: Vec<&str> = dropped
            .iter()
            .map(|permission| permission.as_str())
            .collect();
        let mut policy = create_node_policy();
        policy
            .resources
            .retain(|resource| resource.name == NODE_RESOURCE_NAME);
        for resource in &mut policy.resources {
            resource
                .relations
                .retain(|relation| !dropped.contains(&relation.name.as_str()));
            for relation in &mut resource.relations {
                relation
                    .manages
                    .retain(|managed| !dropped.contains(&managed.as_str()));
            }
        }
        policy
    }

    /// Apply `edit` to the relation `name` on `node` in `policy`.
    fn with_node_relation(mut policy: Policy, name: &str, edit: impl RelationEdit) -> Policy {
        for resource in &mut policy.resources {
            if resource.name != NODE_RESOURCE_NAME {
                continue;
            }
            for relation in &mut resource.relations {
                if relation.name == name {
                    edit(relation);
                }
            }
        }
        policy
    }

    /// A stored body may predate the collection resource and the newer
    /// permissions, but it must be one a defradb build wrote: the fixed ID, a
    /// `node` resource, and only relations a build declares.
    #[test]
    fn a_stored_body_is_validated_as_a_nac_policy_of_this_or_an_older_build() {
        assert!(validate_stored_node_policy(&create_node_policy()).is_ok());

        // An older build's body: no collection resource, and two permissions
        // fewer than this build has.
        let old = older_body(&[
            NodePermission::CollectionCreate,
            NodePermission::CollectionPatch,
        ]);
        assert!(
            validate_stored_node_policy(&old).is_ok(),
            "a body an older build wrote is upgradeable"
        );

        // A foreign ID is refused.
        let mut wrong_id = create_node_policy();
        wrong_id.id = "someone-elses-policy".into();
        let error = validate_stored_node_policy(&wrong_id)
            .unwrap_err()
            .to_string();
        assert!(error.contains("someone-elses-policy"), "{error}");

        // No `node` resource is refused.
        let mut no_node = create_node_policy();
        no_node
            .resources
            .retain(|resource| resource.name != NODE_RESOURCE_NAME);
        let error = validate_stored_node_policy(&no_node)
            .unwrap_err()
            .to_string();
        assert!(error.contains(NODE_RESOURCE_NAME), "{error}");

        // A missing owner relation is refused.
        let mut no_owner = create_node_policy();
        for resource in &mut no_owner.resources {
            if resource.name == NODE_RESOURCE_NAME {
                resource
                    .relations
                    .retain(|relation| relation.name != OWNER_RELATION);
            }
        }
        let error = validate_stored_node_policy(&no_owner)
            .unwrap_err()
            .to_string();
        assert!(error.contains(OWNER_RELATION), "{error}");

        // A relation no build declares is refused.
        let mut foreign = create_node_policy();
        for resource in &mut foreign.resources {
            if resource.name == NODE_RESOURCE_NAME {
                resource
                    .relations
                    .push(Relation::direct("not-a-nac-relation"));
            }
        }
        let error = validate_stored_node_policy(&foreign)
            .unwrap_err()
            .to_string();
        assert!(error.contains("not-a-nac-relation"), "{error}");
    }

    /// Apply `edit` to the relation `name` of `resource` in a copy of the
    /// current body.
    fn edited(resource: &str, name: &str, edit: impl RelationEdit) -> Policy {
        let mut policy = create_node_policy();
        for declared in &mut policy.resources {
            if declared.name != resource {
                continue;
            }
            for relation in &mut declared.relations {
                if relation.name == name {
                    edit(relation);
                }
            }
        }
        policy
    }

    /// The expressions a stored body carries are checked too, not only its
    /// relation names: the shapes older builds wrote are accepted, anything
    /// else is refused rather than replaced at startup.
    #[test]
    fn a_stored_body_is_refused_for_an_expression_no_build_writes() {
        // The first builds gave each permission `owner + admin`, no direct grant.
        let mut first_builds = older_body(&[NodePermission::CollectionCreate]);
        for resource in &mut first_builds.resources {
            for relation in &mut resource.relations {
                if NodePermission::parse(&relation.name).is_some() {
                    relation.expression = RelationExpression::union(vec![
                        RelationExpression::computed_userset(OWNER_RELATION),
                        RelationExpression::computed_userset(ADMIN_RELATION),
                    ]);
                }
            }
        }
        assert!(validate_stored_node_policy(&first_builds).is_ok());

        // `admin` reading a relation the body does not have.
        let dangling = edited(NODE_RESOURCE_NAME, ADMIN_RELATION, |relation| {
            relation.expression = RelationExpression::union(vec![
                RelationExpression::this(),
                RelationExpression::computed_userset("missing"),
            ])
        });
        let error = validate_stored_node_policy(&dangling)
            .unwrap_err()
            .to_string();
        assert!(error.contains(ADMIN_RELATION), "{error}");

        // A permission any reader of `owner` would not hold: direct grants only.
        let direct_only = edited(
            NODE_RESOURCE_NAME,
            NodePermission::DacBypass.as_str(),
            |relation| relation.expression = RelationExpression::this(),
        );
        let error = validate_stored_node_policy(&direct_only)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(NodePermission::DacBypass.as_str()),
            "{error}"
        );

        // `owner` handed a managed relation.
        let owner_manages = edited(NODE_RESOURCE_NAME, OWNER_RELATION, |relation| {
            relation.manages = vec![OWNER_RELATION.into()]
        });
        let error = validate_stored_node_policy(&owner_manages)
            .unwrap_err()
            .to_string();
        assert!(error.contains(OWNER_RELATION), "{error}");

        // A resource no build writes.
        let extra = create_node_policy().with_resource(Resource::new("elsewhere"));
        let error = validate_stored_node_policy(&extra).unwrap_err().to_string();
        assert!(error.contains("elsewhere"), "{error}");
    }

    /// A stored `collection` resource is held to the one this build writes:
    /// an extra arm on a scoped permission, a collection relation that
    /// manages another or restricts its subjects, or a relation declared
    /// twice, is refused, not replaced.
    #[test]
    fn a_stored_body_is_refused_for_a_collection_resource_no_build_writes() {
        let over_granting = edited(
            COLLECTION_RESOURCE_NAME,
            NodePermission::CollectionPatch.as_str(),
            |relation| {
                let RelationExpression::Union(arms) = &mut relation.expression else {
                    panic!("patch-collection is a union");
                };
                arms.push(RelationExpression::computed_userset(
                    COLLECTION_READER_RELATION,
                ));
            },
        );
        let error = validate_stored_node_policy(&over_granting)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(NodePermission::CollectionPatch.as_str()),
            "{error}"
        );

        // A collection relation handed a managed relation, on a direct
        // relation and on a scoped permission.
        for name in [
            COLLECTION_READER_RELATION,
            NodePermission::CollectionPatch.as_str(),
        ] {
            let managing = edited(COLLECTION_RESOURCE_NAME, name, |relation| {
                relation.manages = vec![COLLECTION_OWNER_RELATION.into()]
            });
            let error = validate_stored_node_policy(&managing)
                .unwrap_err()
                .to_string();
            assert!(error.contains(name), "{error}");
        }

        // A subject restriction, on a direct relation and on a scoped
        // permission: this build writes none on a collection relation.
        for name in [
            COLLECTION_READER_RELATION,
            NodePermission::CollectionPatch.as_str(),
        ] {
            let restricted = edited(COLLECTION_RESOURCE_NAME, name, |relation| {
                relation.subject_restriction = Some(zanzibar::SubjectRestriction::Entity)
            });
            let error = validate_stored_node_policy(&restricted)
                .unwrap_err()
                .to_string();
            assert!(error.contains(name), "{error}");
        }

        // A relation declared twice, identically: the lookups see only the
        // first, so the second must be refused by name.
        let mut repeated = create_node_policy();
        for resource in &mut repeated.resources {
            if resource.name == COLLECTION_RESOURCE_NAME {
                let reader = resource
                    .get_relation(COLLECTION_READER_RELATION)
                    .expect("the collection resource has a reader")
                    .clone();
                resource.relations.push(reader);
            }
        }
        let error = validate_stored_node_policy(&repeated)
            .unwrap_err()
            .to_string();
        assert!(error.contains("more than once"), "{error}");
    }

    /// A stored body that repeats a resource, or a relation on `node`, is
    /// refused: every lookup reads the first, so a repeat is never checked
    /// and no build writes one.
    #[test]
    fn a_stored_body_is_refused_for_a_repeated_name() {
        for name in [NODE_RESOURCE_NAME, COLLECTION_RESOURCE_NAME] {
            let mut repeated = create_node_policy();
            let resource = repeated
                .get_resource(name)
                .expect("the current body declares the resource")
                .clone();
            repeated.resources.push(resource);
            let error = validate_stored_node_policy(&repeated)
                .unwrap_err()
                .to_string();
            assert!(
                error.contains(name) && error.contains("more than once"),
                "{error}"
            );
        }

        let mut repeated = create_node_policy();
        for resource in &mut repeated.resources {
            if resource.name == NODE_RESOURCE_NAME {
                let owner = resource
                    .get_relation(OWNER_RELATION)
                    .expect("the node resource has an owner")
                    .clone();
                resource.relations.push(owner);
            }
        }
        let error = validate_stored_node_policy(&repeated)
            .unwrap_err()
            .to_string();
        assert!(
            error.contains(OWNER_RELATION) && error.contains("more than once"),
            "{error}"
        );
    }

    /// The validator refuses a node-wide permission placed on the `collection`
    /// resource, which would give a collection an authority the requirements
    /// never grant it.
    #[test]
    fn validate_refuses_an_extra_relation_on_the_collection_resource() {
        let mut policy = create_node_policy();
        for resource in &mut policy.resources {
            if resource.name == COLLECTION_RESOURCE_NAME {
                resource
                    .relations
                    .push(Relation::direct(NodePermission::CollectionCreate.as_str()));
            }
        }
        let error = validate_node_policy(&policy).unwrap_err();
        assert!(
            error.to_string().contains("create-collection"),
            "the refusal names the offending relation: {error}"
        );
    }

    /// `writer` and `manager` are dropped for now: a body declaring either on
    /// the collection resource, as an earlier draft of this build did, is
    /// refused by the validator and at startup, not accepted or replaced.
    #[test]
    fn validate_refuses_a_dropped_collection_relation() {
        for dropped in ["writer", "manager"] {
            let mut policy = create_node_policy();
            for resource in &mut policy.resources {
                if resource.name == COLLECTION_RESOURCE_NAME {
                    resource.relations.push(Relation::direct(dropped));
                }
            }
            let error = validate_node_policy(&policy).unwrap_err();
            assert!(
                error.to_string().contains(dropped),
                "the refusal names the offending relation: {error}"
            );
            let error = validate_stored_node_policy(&policy)
                .unwrap_err()
                .to_string();
            assert!(error.contains(dropped), "{error}");
        }
    }

    #[test]
    fn validate_refuses_a_policy_without_the_collection_resource() {
        // The node resource alone, as a build before the collection resource
        // wrote it: every node relation is there, the collection resource is
        // not.
        let mut policy = create_node_policy();
        policy
            .resources
            .retain(|resource| resource.name == NODE_RESOURCE_NAME);
        let error = validate_node_policy(&policy).unwrap_err();
        assert!(
            error.to_string().contains(COLLECTION_RESOURCE_NAME),
            "the refusal names the missing resource: {error}"
        );
    }

    /// No build restricts the subjects of a `node` relation or gives `node` a
    /// create rule, so a stored body that does is refused, older or current.
    #[test]
    fn a_stored_body_is_refused_for_a_node_restriction_no_build_writes() {
        let older = older_body(&[NodePermission::CollectionCreate]);
        for (case, body) in [("older", older.clone()), ("current", create_node_policy())] {
            for name in [
                OWNER_RELATION,
                ADMIN_RELATION,
                NodePermission::CollectionPatch.as_str(),
            ] {
                let restricted = with_node_relation(body.clone(), name, |relation| {
                    relation.subject_restriction = Some(zanzibar::SubjectRestriction::Entity)
                });
                let error = validate_stored_node_policy(&restricted)
                    .unwrap_err()
                    .to_string();
                assert!(
                    error.contains(name) && error.contains("restricts"),
                    "{case} body, restricted {name}: {error}"
                );
            }
        }

        let mut gated = older;
        for resource in &mut gated.resources {
            resource.collection_create = Some(OWNER_RELATION.into());
        }
        let error = validate_stored_node_policy(&gated).unwrap_err().to_string();
        assert!(error.contains("create rule"), "{error}");
    }

    /// Every build wrote `admin.manages` from the permission list it declared
    /// the permission relations from, so a list that repeats an entry, names
    /// a permission the body does not declare, or misses one is refused.
    #[test]
    fn a_stored_body_is_refused_for_an_admin_manages_list_no_build_writes() {
        let older = older_body(&[NodePermission::CollectionCreate]);
        let repeated = |body: Policy| {
            with_node_relation(body, ADMIN_RELATION, |relation| {
                relation
                    .manages
                    .push(NodePermission::CollectionPatch.as_str().into())
            })
        };
        let dangling = with_node_relation(older.clone(), ADMIN_RELATION, |relation| {
            relation
                .manages
                .push(NodePermission::CollectionCreate.as_str().into())
        });
        let missing = with_node_relation(older.clone(), ADMIN_RELATION, |relation| {
            relation
                .manages
                .retain(|managed| managed != NodePermission::DacBypass.as_str())
        });
        for (case, body) in [
            ("older body, repeated entry", repeated(older)),
            (
                "current body, repeated entry",
                repeated(create_node_policy()),
            ),
            ("older body, undeclared entry", dangling),
            ("older body, missing entry", missing),
        ] {
            let error = validate_stored_node_policy(&body).unwrap_err().to_string();
            assert!(
                error.contains(ADMIN_RELATION) && error.contains("managed relations"),
                "{case}: {error}"
            );
        }
    }

    /// Only builds since the `collection` resource write it, so a body that
    /// has one must be this build's, less a newest run of the permissions
    /// added since: the bodies from before `backup-store`, from before
    /// `backup-import` and from before `backup-export` pass, while one
    /// lacking `backup-export` alone, an older `node` resource beside it, a
    /// node permission in the older expression form, or a `create` rule on
    /// the collection resource is refused, not replaced.
    #[test]
    fn a_stored_body_with_the_collection_resource_is_refused_unless_a_build_with_it_wrote_it() {
        assert!(
            validate_stored_node_policy(&node_policy_without(&[NodePermission::BackupStore]))
                .is_ok(),
            "the body from before backup-store is upgradeable"
        );
        assert!(
            validate_stored_node_policy(&node_policy_without(&[
                NodePermission::BackupImport,
                NodePermission::BackupStore
            ]))
            .is_ok(),
            "the body from before backup-import is upgradeable"
        );
        assert!(
            validate_stored_node_policy(&node_policy_without(&[
                NodePermission::BackupExport,
                NodePermission::BackupImport,
                NodePermission::BackupStore
            ]))
            .is_ok(),
            "the body from before backup-export is upgradeable"
        );
        assert!(
            validate_stored_node_policy(&node_policy_without(&[NodePermission::BackupImport]))
                .is_err(),
            "no build wrote backup-store without backup-import"
        );
        assert!(
            validate_stored_node_policy(&node_policy_without(&[NodePermission::BackupExport]))
                .is_err(),
            "no build wrote backup-import without backup-export"
        );
        let mut no_node_patch = create_node_policy();
        for resource in &mut no_node_patch.resources {
            if resource.name != NODE_RESOURCE_NAME {
                continue;
            }
            resource
                .relations
                .retain(|relation| relation.name != NodePermission::CollectionPatch.as_str());
            for relation in &mut resource.relations {
                relation
                    .manages
                    .retain(|managed| managed != NodePermission::CollectionPatch.as_str());
            }
        }
        let older_form = with_node_relation(
            create_node_policy(),
            NodePermission::DacBypass.as_str(),
            |relation| {
                relation.expression = RelationExpression::union(vec![
                    RelationExpression::computed_userset(OWNER_RELATION),
                    RelationExpression::computed_userset(ADMIN_RELATION),
                ])
            },
        );
        let mut gated = create_node_policy();
        for resource in &mut gated.resources {
            if resource.name == COLLECTION_RESOURCE_NAME {
                resource.collection_create = Some(COLLECTION_OWNER_RELATION.into());
            }
        }
        for (case, body) in [
            ("node without patch-collection", no_node_patch),
            ("node permission in the older form", older_form),
            ("collection create rule", gated),
        ] {
            let error = validate_stored_node_policy(&body).unwrap_err().to_string();
            assert!(
                error.contains("not the body this build or an older one with it writes"),
                "{case}: {error}"
            );
        }
    }
}
