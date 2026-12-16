use std::fmt;

use super::node::{Node, Path};

/// Which creation permission of a `collection` section.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreateKind {
    /// `create`: a create it admits is final.
    Strong,
    /// `weak_create`: a create only it admits is tentative.
    Weak,
}

impl fmt::Display for CreateKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Strong => "create",
            Self::Weak => "weak_create",
        })
    }
}

/// The finality permission that makes a relation an authority relation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reader {
    Finalize {
        resource: String,
    },
    Create {
        resource: String,
    },
    /// A permission a `create` arrow of `resource` reads on a linked document.
    Arrow {
        permission: Node,
        resource: String,
    },
}

impl fmt::Display for Reader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Finalize { resource } => write!(f, "{resource}.finalize"),
            Self::Create { resource } => write!(f, "the collection create of '{resource}'"),
            Self::Arrow {
                permission,
                resource,
            } => write!(
                f,
                "{permission}, which the collection create of '{resource}' reads"
            ),
        }
    }
}

/// Why an expression is not of the plain shape a finality permission or a
/// creation permission must have.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Why {
    Difference,
    Intersection,
    This,
    Owner,
    Arrow {
        link: String,
        permission: String,
    },
    Permission(String),
    Unknown {
        name: String,
        resource: String,
    },
    ArrowLink {
        link: String,
        permission: String,
        resource: String,
    },
    ArrowTypes {
        link: String,
        permission: String,
        resource: String,
    },
    ArrowPermission {
        link: String,
        permission: String,
        target: String,
    },
}

impl fmt::Display for Why {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Difference => f.write_str("it uses difference"),
            Self::Intersection => f.write_str("it uses intersection"),
            Self::This => f.write_str("it names '_this'"),
            Self::Owner => f.write_str("'owner' cannot be named"),
            Self::Arrow { link, permission } => write!(
                f,
                "it looks through another object with '{link}->{permission}'"
            ),
            Self::Permission(name) => write!(f, "'{name}' is a permission, not a relation"),
            Self::Unknown { name, resource } => {
                write!(f, "'{name}' is not a relation of '{resource}'")
            }
            Self::ArrowLink {
                link,
                permission,
                resource,
            } => write!(
                f,
                "arrow '{link}->{permission}': '{link}' is not a relation of '{resource}'"
            ),
            Self::ArrowTypes {
                link,
                permission,
                resource,
            } => write!(
                f,
                "arrow '{link}->{permission}': relation '{resource}.{link}' must accept exactly one resource, the linked document's"
            ),
            Self::ArrowPermission {
                link,
                permission,
                target,
            } => write!(
                f,
                "arrow '{link}->{permission}': '{permission}' is not a permission of '{target}'"
            ),
        }
    }
}

/// A policy, or a revision of one, breaks a constraint on its shape.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error(transparent)]
pub struct ShapeError(Box<Rejection>);

impl ShapeError {
    /// Which constraint is broken, and where.
    pub fn rejection(&self) -> &Rejection {
        &self.0
    }
}

impl From<Rejection> for ShapeError {
    fn from(rejection: Rejection) -> Self {
        Self(Box::new(rejection))
    }
}

/// Why a policy, or a revision of one, breaks a constraint on its shape.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Rejection {
    /// A relation of a document policy declares no `types`.
    #[error("relation '{0}' declares no types: every relation of a document policy must name the subjects it accepts (actor, a resource, or resource->relation)")]
    Untyped(Node),

    /// Constraint 1: a relation is reached again from one that manages it.
    #[error("management is not a hierarchy: {0}")]
    NotHierarchy(Path),

    /// Constraint 2 (and 3 across revisions): the revision is fine alone but
    /// not together with the revisions before it.
    #[error("together with the earlier revisions of the policy: {0}")]
    Revisions(ShapeError),

    /// Constraint 3: an authority relation is managed.
    #[error("authority relation '{relation}' (read by {reader}) must not be managed by another relation, but '{manager}' manages it")]
    AuthorityManaged {
        relation: Node,
        reader: Reader,
        manager: Node,
    },

    /// Constraint 3: an authority relation accepts an object.
    #[error("authority relation '{relation}' (read by {reader}) must accept only actors and usersets of owner-only relations, but it accepts '{found}'")]
    AuthorityType {
        relation: Node,
        reader: Reader,
        found: String,
    },

    /// Constraint 3: an authority relation accepts a userset of a managed
    /// relation.
    #[error("authority relation '{relation}' (read by {reader}) accepts '{found}', but '{target}' is managed by '{manager}'")]
    AuthorityUsersetManaged {
        relation: Node,
        reader: Reader,
        found: String,
        target: Node,
        manager: Node,
    },

    /// Constraint 3: an authority relation accepts a userset of a relation
    /// that takes more than actors.
    #[error("authority relation '{relation}' (read by {reader}) accepts '{found}', but '{target}' accepts subjects other than actors")]
    AuthorityUsersetOpen {
        relation: Node,
        reader: Reader,
        found: String,
        target: Node,
    },

    /// Constraint 4: `finalize`, or a permission an arrow reads, is not a
    /// union of relations.
    #[error("permission '{permission}' must be a union of relations of '{}': {why}", .permission.resource)]
    NotUnion { permission: Node, why: Why },

    /// Constraint 4: a creation permission is not made of relations and
    /// arrows by union and intersection.
    #[error("collection {kind} of resource '{resource}' must be a union or intersection of relations and arrows: {why}")]
    CreateShape {
        kind: CreateKind,
        resource: String,
        why: Why,
    },

    #[error("collection {kind} of resource '{resource}' is not a valid expression: {error}")]
    CreateSyntax {
        kind: CreateKind,
        resource: String,
        error: String,
    },

    #[error("collection weak_create of resource '{0}' must not be empty: omit it to have no tentative creates")]
    WeakCreateEmpty(String),

    #[error("collection weak_create of resource '{0}' cannot be \"*\": omit create, or write \"*\" there, to let anyone create")]
    WeakCreateAnyone(String),

    #[error("permission '{permission}' is not a valid expression: {error}")]
    PermissionSyntax { permission: Node, error: String },

    /// A `delete` permission names someone besides the owner.
    #[error("the delete permission of resource '{resource}' must have no expression: only a document's owner deletes it (found \"{expr}\")")]
    DeleteExpression { resource: String, expr: String },

    /// The policy is valid, but the relationship log cannot follow a userset
    /// of a permission.
    #[error("relation '{relation}' accepts '{found}', a userset of a permission, which the relationship log cannot follow")]
    PermissionUserset { relation: Node, found: String },
}
