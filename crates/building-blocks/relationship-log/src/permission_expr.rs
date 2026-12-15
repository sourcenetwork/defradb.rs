/// A permission's expression over relations, as a document's blocks are
/// judged by it. The owner of an object holds every permission whatever the
/// expression says.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PermissionExpr {
    /// The members of a relation of the object; `owner` names its owner.
    Relation(String),
    /// `link->permission`: the permission on the document the object links
    /// to through the field bound to `link`.
    Arrow { link: String, permission: String },
    /// Held through any term. An empty union is held by nobody.
    Union(Vec<PermissionExpr>),
    /// Held through every term. An empty intersection is held by nobody.
    Intersection(Vec<PermissionExpr>),
    /// Held through the first and not the second.
    Difference(Box<PermissionExpr>, Box<PermissionExpr>),
}

impl PermissionExpr {
    pub fn relation(name: impl Into<String>) -> Self {
        Self::Relation(name.into())
    }

    /// The relations it names directly, wherever they appear.
    pub(crate) fn relations(&self) -> Vec<&str> {
        match self {
            Self::Relation(relation) => vec![relation.as_str()],
            Self::Arrow { .. } => Vec::new(),
            Self::Union(terms) | Self::Intersection(terms) => {
                terms.iter().flat_map(Self::relations).collect()
            }
            Self::Difference(base, subtract) => {
                let mut relations = base.relations();
                relations.extend(subtract.relations());
                relations
            }
        }
    }
}

/// The permission whose holders write a document's data.
pub const WRITE: &str = "update";

/// The permission whose holders stamp a document's blocks.
pub const FINALIZE: &str = "finalize";
