use rapidhash::{HashMapExt as _, RapidHashMap};

use crate::{CreateExpr, CreateRule, PermissionExpr};

/// What one policy revision says about one relation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RelationRules {
    /// The relations of the same resource whose members may grant and revoke
    /// this one: the inverse of the policy's `manages`.
    pub managed_by: Vec<String>,
    /// Whether an actor may be granted the relation directly.
    pub accepts_actor: bool,
    /// The usersets (resource, relation) the relation accepts as subjects.
    pub usersets: Vec<(String, String)>,
    /// Read by a finality permission (`finalize`, `create`, or a permission a
    /// `create` arrow reads): a grant of it to a userset must name an object
    /// of the same owner whose create is final.
    pub authority: bool,
}

impl RelationRules {
    /// A relation that takes actors and that only the owner edits.
    pub fn actors() -> Self {
        Self {
            accepts_actor: true,
            ..Self::default()
        }
    }

    pub fn managed_by(mut self, manager: impl Into<String>) -> Self {
        self.managed_by.push(manager.into());
        self
    }

    pub fn userset(mut self, resource: impl Into<String>, relation: impl Into<String>) -> Self {
        self.usersets.push((resource.into(), relation.into()));
        self
    }

    pub fn authority(mut self) -> Self {
        self.authority = true;
        self
    }

    pub(crate) fn accepts_userset(&self, resource: &str, relation: &str) -> bool {
        self.usersets
            .iter()
            .any(|(res, rel)| res == resource && rel == relation)
    }
}

/// What one policy revision says about one resource.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResourceRules {
    pub relations: RapidHashMap<String, RelationRules>,
    /// Permissions a `create` arrow reads on a linked document of this
    /// resource, each a union of relations.
    pub permissions: RapidHashMap<String, Vec<String>>,
    /// Who may create a document in a collection of this resource, finally.
    pub create: CreateRule,
    /// Who may create a document tentatively. Absent: nobody.
    pub weak_create: Option<CreateExpr>,
    /// Every permission of the resource as a document's blocks are judged
    /// by it: `update` makes a writer, `finalize` a finalizer. A permission
    /// absent here is the owner's alone.
    pub expressions: RapidHashMap<String, PermissionExpr>,
}

impl ResourceRules {
    pub fn relation(mut self, name: impl Into<String>, rules: RelationRules) -> Self {
        self.relations.insert(name.into(), rules);
        self
    }

    pub fn permission<I, S>(mut self, name: impl Into<String>, relations: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        self.permissions
            .insert(name.into(), relations.into_iter().map(Into::into).collect());
        self
    }

    pub fn create(mut self, expr: CreateExpr) -> Self {
        self.create = CreateRule::Expr(expr);
        self
    }

    pub fn weak_create(mut self, expr: CreateExpr) -> Self {
        self.weak_create = Some(expr);
        self
    }

    pub fn expression(mut self, permission: impl Into<String>, expr: PermissionExpr) -> Self {
        self.expressions.insert(permission.into(), expr);
        self
    }
}

/// One policy revision: the management graph the rules read.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Revision {
    pub resources: RapidHashMap<String, ResourceRules>,
}

impl Revision {
    pub fn new() -> Self {
        Self {
            resources: RapidHashMap::new(),
        }
    }

    pub fn resource(mut self, name: impl Into<String>, rules: ResourceRules) -> Self {
        self.resources.insert(name.into(), rules);
        self
    }

    pub(crate) fn relation(&self, resource: &str, relation: &str) -> Option<&RelationRules> {
        self.resources.get(resource)?.relations.get(relation)
    }
}
