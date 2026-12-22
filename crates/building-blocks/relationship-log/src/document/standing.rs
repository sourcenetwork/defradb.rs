//! Whether an actor holds a permission on an object in a set of operations
//! taken as the valid ones: the tuples of the set, the object's owner, and
//! the links its create carries, under the revisions a view of the log has
//! in force.

use crate::bitset::BitSet;
use crate::evaluator::Judged;
use crate::{Action, Domain, PermissionExpr, Result, Revision, Subject, OWNER};

/// The operations taken as valid, asked about one at a time.
pub(super) trait ValidSet {
    /// Whether the operation at `at` is in the set.
    fn valid(&mut self, at: usize) -> Result<bool>;
}

impl<F> ValidSet for F
where
    F: FnMut(usize) -> Result<bool>,
{
    fn valid(&mut self, at: usize) -> Result<bool> {
        self(at)
    }
}

/// Permission checks over one valid set. `view` is the set of operations
/// whose bumps decide each collection's revision.
pub(super) struct Standing<'s, 'a, D, S>
where
    D: Domain,
    S: ValidSet,
{
    pub(super) judged: &'s Judged<'a, D>,
    pub(super) view: &'s BitSet,
    pub(super) set: S,
}

impl<'s, 'a, D, S> Standing<'s, 'a, D, S>
where
    D: Domain,
    S: ValidSet,
{
    /// Whether some create of `object` is in the set; a collection always
    /// exists.
    pub(super) fn exists(&mut self, object: &D::Object) -> Result<bool> {
        let facts = &self.judged.facts;
        if facts.is_collection(object) {
            return Ok(true);
        }
        for &create in facts.log.creates_of(object) {
            if facts.bound(create) && self.set.valid(create)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn revision(&self, object: &D::Object) -> Option<&'a Revision> {
        let facts = &self.judged.facts;
        let home = facts.home(object)?;
        let at = facts.revision_in(home, |bump| self.view.contains(bump))?;
        Some(facts.context.revision(at))
    }

    /// Whether `actor` holds `permission` on `object`: its owner, while it
    /// exists, holds every permission; anyone else as the permission's
    /// expression says, or as [`crate::default_of`] says when the resource
    /// does not express it, or through a permission [`crate::implied_by`]
    /// names. A permission the resource neither expresses nor defaults is
    /// the owner's alone, unless one that implies it is held.
    pub(super) fn holds(
        &mut self,
        actor: &D::Actor,
        object: &D::Object,
        permission: &str,
    ) -> Result<bool> {
        self.holds_in(actor, object, permission, &mut Vec::new())
    }

    fn holds_in(
        &mut self,
        actor: &D::Actor,
        object: &D::Object,
        permission: &str,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        if !self.exists(object)? {
            return Ok(false);
        }
        let facts = &self.judged.facts;
        if facts.owner(object) == Some(actor) {
            return Ok(true);
        }
        if path.iter().any(|(o, p)| o == object && p == permission) {
            return Ok(false);
        }
        let expressed = self
            .revision(object)
            .zip(facts.resource(object))
            .and_then(|(revision, resource)| revision.resources.get(resource))
            .and_then(|rules| rules.expressions.get(permission));
        path.push((object.clone(), permission.to_owned()));
        let held = self.held_as_said(actor, object, permission, expressed, path);
        path.pop();
        held
    }

    fn held_as_said(
        &mut self,
        actor: &D::Actor,
        object: &D::Object,
        permission: &str,
        expressed: Option<&PermissionExpr>,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        let said = match (expressed, crate::default_of(permission)) {
            (Some(expr), _) => self.eval(actor, object, expr, path)?,
            (None, Some(default)) => self.holds_in(actor, object, default, path)?,
            (None, None) => false,
        };
        if said {
            return Ok(true);
        }
        for implied in crate::implied_by(permission) {
            if self.holds_in(actor, object, implied, path)? {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn eval(
        &mut self,
        actor: &D::Actor,
        object: &D::Object,
        expr: &PermissionExpr,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        match expr {
            PermissionExpr::Relation(relation) => {
                self.member(actor, object, relation, &mut Vec::new())
            }
            PermissionExpr::Arrow { link, permission } => {
                let facts = &self.judged.facts;
                let targets: Vec<D::Object> = facts
                    .links(object)
                    .iter()
                    .filter(|l| &l.relation == link)
                    .map(|l| l.object.clone())
                    .collect();
                for target in targets {
                    if self.holds_in(actor, &target, permission, path)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            PermissionExpr::Union(terms) => {
                for term in terms {
                    if self.eval(actor, object, term, path)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            PermissionExpr::Intersection(terms) => {
                for term in terms {
                    if !self.eval(actor, object, term, path)? {
                        return Ok(false);
                    }
                }
                Ok(!terms.is_empty())
            }
            PermissionExpr::Difference(base, subtract) => Ok(self
                .eval(actor, object, base, path)?
                && !self.eval(actor, object, subtract, path)?),
        }
    }

    /// Whether `actor` holds `relation` on `object` through a grant in the
    /// set that no revocation in the set had not seen it, directly or through
    /// usersets the object's revision accepts.
    pub(super) fn member(
        &mut self,
        actor: &D::Actor,
        object: &D::Object,
        relation: &str,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        let facts = &self.judged.facts;
        if relation == OWNER {
            return Ok(facts.owner(object) == Some(actor) && self.exists(object)?);
        }
        if path.iter().any(|(o, r)| o == object && r == relation) {
            return Ok(false);
        }
        let revision = self.revision(object);
        let log = facts.log;
        for &grant in log.grants_on(object, relation) {
            if !self.set.valid(grant)? || self.cancelled(grant)? {
                continue;
            }
            let Action::Grant(tuple) = &log.op(grant).action else {
                continue;
            };
            let held = match &tuple.subject {
                Subject::Actor(holder) => facts.context.holds(holder, actor),
                Subject::Userset {
                    object: group,
                    relation: member,
                } => {
                    let follows = revision.is_some_and(|revision| {
                        facts.accepts_userset(revision, object, relation, group, member)
                    });
                    if !follows {
                        continue;
                    }
                    path.push((object.clone(), relation.to_owned()));
                    let held = self.member(actor, group, member, path);
                    path.pop();
                    held?
                }
            };
            if held {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// A revocation in the set cancels the grant unless the grant had seen it.
    fn cancelled(&mut self, grant: usize) -> Result<bool> {
        let log = self.judged.facts.log;
        let Action::Grant(tuple) = &log.op(grant).action else {
            return Ok(false);
        };
        for &revoke in log.revokes_of(tuple) {
            if !log.precedes(revoke, grant) && self.set.valid(revoke)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
}
