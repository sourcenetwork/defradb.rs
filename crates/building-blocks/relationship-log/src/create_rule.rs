/// One term or combination of terms of a collection's `create` or
/// `weak_create` permission. There is no difference: a subtracted relation
/// would let a grant take a creator away.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CreateExpr {
    /// A relation on the collection.
    Relation(String),
    /// `link->permission`: a permission on the document the new one links to
    /// through the field bound to `link`. The permission is a union of
    /// relations of the linked document's resource.
    Arrow { link: String, permission: String },
    /// Admitted through any term. An empty union admits nobody.
    Union(Vec<CreateExpr>),
    /// Admitted through every term. An empty intersection admits nobody.
    Intersection(Vec<CreateExpr>),
}

impl CreateExpr {
    pub fn relation(name: impl Into<String>) -> Self {
        Self::Relation(name.into())
    }

    pub fn arrow(link: impl Into<String>, permission: impl Into<String>) -> Self {
        Self::Arrow {
            link: link.into(),
            permission: permission.into(),
        }
    }
}

/// A collection's `create` permission.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum CreateRule {
    /// `create` absent or `"*"`: anyone may create, and the create is final.
    #[default]
    Anyone,
    Expr(CreateExpr),
}
