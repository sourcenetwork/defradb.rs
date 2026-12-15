//! Tier 2: whether an operation is valid in a causally closed set of
//! operations (a view: the whole log, a pinned view, or one operation's own
//! causal past for intake).
//!
//! Validity is defined by recursion: an operation stands on the grants that
//! give its author authority, the revocations that could cancel them, and the
//! creates of the objects it touches. Under a policy whose management is a
//! hierarchy, each of those is about a relation strictly higher, or an object
//! strictly higher, so the recursion is well founded and has one answer
//! whatever order it is evaluated in. Meeting an operation again while it is
//! still being judged means the policy is not a hierarchy, and is reported
//! rather than guessed.

use rapidhash::{HashMapExt as _, RapidHashMap};

use crate::bitset::BitSet;
use crate::creates::any_create_before;
use crate::evaluator::Judged;
use crate::{Action, Create, CreateExpr, CreateRule, Domain, Error, Result, Subject, OWNER};

#[derive(Clone, Copy)]
enum State {
    Judging,
    Done(bool),
}

pub(crate) struct View<'v, 'a, D>
where
    D: Domain,
{
    judged: &'v Judged<'a, D>,
    intake: &'v [Option<bool>],
    members: &'v BitSet,
    memo: RapidHashMap<usize, State>,
    /// The validity of every member but one, known beforehand.
    known: Option<(&'v BitSet, usize)>,
}

impl<'v, 'a, D> View<'v, 'a, D>
where
    D: Domain,
{
    pub(crate) fn new(
        judged: &'v Judged<'a, D>,
        intake: &'v [Option<bool>],
        members: &'v BitSet,
    ) -> Self {
        Self {
            judged,
            intake,
            members,
            memo: RapidHashMap::new(),
            known: None,
        }
    }

    /// A view whose members' validity is `known`, but for `fresh`'s: the
    /// whole log with one more operation that withdraws nothing, so takes
    /// nothing from any other.
    pub(crate) fn seeded(
        judged: &'v Judged<'a, D>,
        intake: &'v [Option<bool>],
        members: &'v BitSet,
        known: &'v BitSet,
        fresh: usize,
    ) -> Self {
        Self {
            known: Some((known, fresh)),
            ..Self::new(judged, intake, members)
        }
    }

    /// Valid in this view: admitted at intake, and standing here.
    pub(crate) fn valid(&mut self, at: usize) -> Result<bool> {
        if !self.members.contains(at) {
            return Ok(false);
        }
        if let Some((known, fresh)) = self.known {
            if at != fresh {
                return Ok(known.contains(at));
            }
        }
        match self.memo.get(&at) {
            Some(State::Done(valid)) => return Ok(*valid),
            Some(State::Judging) => return Err(self.not_hierarchical(at)),
            None => {}
        }
        let Some(admitted) = self.intake[at] else {
            return Err(self.not_hierarchical(at));
        };
        self.memo.insert(at, State::Judging);
        let valid = admitted && self.stands(at)?;
        self.memo.insert(at, State::Done(valid));
        Ok(valid)
    }

    /// Whether the operation at `at` stands in this view, its intake aside.
    /// Intake is this, judged in the view of the operation's own causal past.
    pub(crate) fn judge(&mut self, at: usize) -> Result<bool> {
        self.memo.insert(at, State::Judging);
        let stands = self.stands(at)?;
        self.memo.insert(at, State::Done(stands));
        Ok(stands)
    }

    fn not_hierarchical(&self, at: usize) -> Error {
        Error::NotHierarchical(format!("{:?}", self.judged.facts.log.op(at).id))
    }

    fn stands(&mut self, at: usize) -> Result<bool> {
        if self.judged.finality.finals.contains(at) {
            return Ok(true);
        }
        Ok(!self.withdrawn(at) && self.authorized(at)?)
    }

    /// A bump of the operation's collection to a further revision, which had
    /// not seen the operation, withdrew the revision it was judged under.
    fn withdrawn(&self, at: usize) -> bool {
        let judged = self.judged;
        let facts = &judged.facts;
        if matches!(facts.log.op(at).action, Action::Bump(_)) {
            return false;
        }
        let (Some(home), Some(revision)) = (facts.op_home(at), facts.revision_index(at)) else {
            return false;
        };
        facts.log.bumps_of(home).iter().any(|&bump| {
            self.members.contains(bump)
                && !facts.log.precedes(at, bump)
                && facts
                    .bump_target(bump)
                    .is_some_and(|target| target > revision)
        })
    }

    fn authorized(&mut self, at: usize) -> Result<bool> {
        let judged = self.judged;
        let facts = &judged.facts;
        if !judged.finality.well_formed.contains(at) {
            return Ok(false);
        }
        let op = facts.log.op(at);
        match &op.action {
            Action::Bump(bump) => Ok(facts.owner(&bump.collection) == Some(&op.author)),
            Action::Create(create) => self.create_authorized(at, create),
            Action::Grant(tuple) | Action::Revoke(tuple) => {
                if !self.exists(at, &tuple.object)? {
                    return Ok(false);
                }
                if facts.owner(&tuple.object) == Some(&op.author) {
                    return Ok(true);
                }
                let managers = facts
                    .revision(at)
                    .zip(facts.resource(&tuple.object))
                    .and_then(|(revision, resource)| revision.relation(resource, &tuple.relation))
                    .map_or(&[][..], |rules| rules.managed_by.as_slice());
                for manager in managers {
                    if self.member(at, &op.author, &tuple.object, manager, &mut Vec::new())? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
        }
    }

    fn create_authorized(&mut self, at: usize, create: &Create<D>) -> Result<bool> {
        let judged = self.judged;
        let facts = &judged.facts;
        let rules = facts
            .revision(at)
            .zip(facts.resource(&create.collection))
            .and_then(|(revision, resource)| revision.resources.get(resource));
        let Some(rules) = rules else {
            return Ok(false);
        };
        match &rules.create {
            CreateRule::Anyone => return Ok(true),
            CreateRule::Expr(expr) => {
                if self.admits(at, create, expr)? {
                    return Ok(true);
                }
            }
        }
        match &rules.weak_create {
            Some(expr) => self.admits(at, create, expr),
            None => Ok(false),
        }
    }

    fn admits(&mut self, at: usize, create: &Create<D>, expr: &CreateExpr) -> Result<bool> {
        let judged = self.judged;
        let facts = &judged.facts;
        let author = &facts.log.op(at).author;
        match expr {
            CreateExpr::Relation(relation) => {
                self.member(at, author, &create.collection, relation, &mut Vec::new())
            }
            CreateExpr::Arrow { link, permission } => {
                let Some(target) = create.links.iter().find(|l| &l.relation == link) else {
                    return Ok(false);
                };
                let target = &target.object;
                if !self.exists(at, target)? {
                    return Ok(false);
                }
                if facts.owner_holds(at, author, target, permission) {
                    return Ok(true);
                }
                for relation in facts.permission_relations(at, target, permission) {
                    if self.member(at, author, target, relation, &mut Vec::new())? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            CreateExpr::Union(terms) => {
                for term in terms {
                    if self.admits(at, create, term)? {
                        return Ok(true);
                    }
                }
                Ok(false)
            }
            CreateExpr::Intersection(terms) => {
                for term in terms {
                    if !self.admits(at, create, term)? {
                        return Ok(false);
                    }
                }
                Ok(!terms.is_empty())
            }
        }
    }

    /// The object exists for the operation at `at`: a collection, or a
    /// document with a create in the operation's causal past valid here.
    fn exists(&mut self, at: usize, object: &D::Object) -> Result<bool> {
        let judged = self.judged;
        let facts = &judged.facts;
        if facts.is_collection(object) {
            return Ok(true);
        }
        any_create_before(facts.log, object, at, |create| self.valid(create))
    }

    /// Whether `actor` holds `relation` on `object` for the operation at
    /// `at`: through a grant valid here, in its causal past, that no valid
    /// revocation which had not seen the operation cancels; directly or
    /// through usersets its revision accepts.
    fn member(
        &mut self,
        at: usize,
        actor: &D::Actor,
        object: &D::Object,
        relation: &str,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        if path.iter().any(|(o, r)| o == object && r == relation) {
            return Ok(false);
        }
        if relation == OWNER {
            let facts = &self.judged.facts;
            return Ok(facts.owner(object) == Some(actor) && self.exists(at, object)?);
        }
        path.push((object.clone(), relation.to_owned()));
        let found = self.member_step(at, actor, object, relation, path);
        path.pop();
        found
    }

    fn member_step(
        &mut self,
        at: usize,
        actor: &D::Actor,
        object: &D::Object,
        relation: &str,
        path: &mut Vec<(D::Object, String)>,
    ) -> Result<bool> {
        let judged = self.judged;
        let facts = &judged.facts;
        let log = facts.log;
        for &grant in log.grants_on(object, relation) {
            if !log.precedes(grant, at) {
                continue;
            }
            let Action::Grant(tuple) = &log.op(grant).action else {
                continue;
            };
            let group = match &tuple.subject {
                Subject::Actor(holder) if facts.context.holds(holder, actor) => None,
                Subject::Actor(_) => continue,
                Subject::Userset {
                    object: group,
                    relation: member,
                } if facts.follows_userset(at, object, relation, group, member) => {
                    Some((group, member))
                }
                Subject::Userset { .. } => continue,
            };
            if !self.valid(grant)? || !self.relied(at, grant)? {
                continue;
            }
            let holds = match group {
                None => true,
                Some((group, member)) => self.member(at, actor, group, member, path)?,
            };
            if holds {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Remove-wins, seen from the operation at `at`: no valid revocation
    /// cancels the grant unless it had seen the operation.
    fn relied(&mut self, at: usize, grant: usize) -> Result<bool> {
        let judged = self.judged;
        let log = judged.facts.log;
        let Action::Grant(tuple) = &log.op(grant).action else {
            return Ok(false);
        };
        for &revoke in log.revokes_of(tuple) {
            if log.precedes(revoke, grant) || log.precedes(at, revoke) {
                continue;
            }
            if self.valid(revoke)? {
                return Ok(false);
            }
        }
        Ok(true)
    }
}
