//! Tier 1. Whether an operation is final reads only its own causal past and
//! the finality of what is in it, so one pass in causal order decides every
//! operation, the same in every view.

use crate::bitset::BitSet;
use crate::creates::any_create_before;
use crate::facts::Facts;
use crate::well_formed::well_formed;
use crate::{Action, Create, CreateExpr, CreateRule, Domain, Result, Subject, Tuple, OWNER};

#[derive(Clone, Debug)]
pub(crate) struct Finality {
    pub(crate) well_formed: BitSet,
    pub(crate) finals: BitSet,
}

pub(crate) fn finality<D>(facts: &Facts<'_, D>) -> Result<Finality>
where
    D: Domain,
{
    let len = facts.log.len();
    let mut tier = Finality {
        well_formed: BitSet::new(len),
        finals: BitSet::new(len),
    };
    for &at in facts.log.topological() {
        decide(facts, &mut tier, at)?;
    }
    Ok(tier)
}

/// Decide the operation at `at`, every operation in its causal past decided.
pub(crate) fn decide<D>(facts: &Facts<'_, D>, tier: &mut Finality, at: usize) -> Result<()>
where
    D: Domain,
{
    if well_formed(facts, &tier.finals, at)? {
        tier.well_formed.insert(at);
        if is_final(facts, &tier.finals, at)? {
            tier.finals.insert(at);
        }
    }
    Ok(())
}

fn is_final<D>(facts: &Facts<'_, D>, finals: &BitSet, at: usize) -> Result<bool>
where
    D: Domain,
{
    let op = facts.log.op(at);
    match &op.action {
        Action::Bump(_) => Ok(owns_bumped(facts, at)),
        Action::Create(create) => final_create(facts, finals, at, create),
        Action::Grant(tuple) | Action::Revoke(tuple) => {
            if facts.owner(&tuple.object) != Some(&op.author) {
                return Ok(false);
            }
            Ok(facts.is_collection(&tuple.object)
                || any_create_before(facts.log, &tuple.object, at, |c| Ok(finals.contains(c)))?)
        }
    }
}

/// A bump by the collection's owner is final even when the version it names
/// is not in force: it has no effect, but it is not void.
fn owns_bumped<D>(facts: &Facts<'_, D>, at: usize) -> bool
where
    D: Domain,
{
    let op = facts.log.op(at);
    let Action::Bump(bump) = &op.action else {
        return false;
    };
    facts.owner(&bump.collection) == Some(&op.author)
}

fn final_create<D>(
    facts: &Facts<'_, D>,
    finals: &BitSet,
    at: usize,
    create: &Create<D>,
) -> Result<bool>
where
    D: Domain,
{
    let (Some(resource), Some(revision)) = (facts.resource(&create.collection), facts.revision(at))
    else {
        return Ok(false);
    };
    let Some(rules) = revision.resources.get(resource) else {
        return Ok(false);
    };
    match &rules.create {
        CreateRule::Anyone => Ok(true),
        CreateRule::Expr(expr) => final_admits(facts, finals, at, create, expr),
    }
}

/// Whether `expr` admits the create's author through final operations only,
/// in the create's causal past: a strong create.
fn final_admits<D>(
    facts: &Facts<'_, D>,
    finals: &BitSet,
    at: usize,
    create: &Create<D>,
    expr: &CreateExpr,
) -> Result<bool>
where
    D: Domain,
{
    let author = &facts.log.op(at).author;
    match expr {
        CreateExpr::Relation(relation) => final_member(
            facts,
            finals,
            at,
            author,
            &create.collection,
            relation,
            &mut Vec::new(),
        ),
        CreateExpr::Arrow { link, permission } => {
            let Some(target) = create.links.iter().find(|l| &l.relation == link) else {
                return Ok(false);
            };
            let target = &target.object;
            let exists = facts.is_collection(target)
                || any_create_before(facts.log, target, at, |c| Ok(finals.contains(c)))?;
            if !exists {
                return Ok(false);
            }
            if facts.owner_holds(at, author, target, permission) {
                return Ok(true);
            }
            for relation in facts.permission_relations(at, target, permission) {
                if final_member(facts, finals, at, author, target, relation, &mut Vec::new())? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        CreateExpr::Union(terms) => {
            for term in terms {
                if final_admits(facts, finals, at, create, term)? {
                    return Ok(true);
                }
            }
            Ok(false)
        }
        CreateExpr::Intersection(terms) => {
            for term in terms {
                if !final_admits(facts, finals, at, create, term)? {
                    return Ok(false);
                }
            }
            Ok(!terms.is_empty())
        }
    }
}

/// Whether `actor` holds `relation` on `object` through final grants in the
/// causal past of `at` that no final revocation there cancels.
fn final_member<D>(
    facts: &Facts<'_, D>,
    finals: &BitSet,
    at: usize,
    actor: &D::Actor,
    object: &D::Object,
    relation: &str,
    path: &mut Vec<(D::Object, String)>,
) -> Result<bool>
where
    D: Domain,
{
    if path.iter().any(|(o, r)| o == object && r == relation) {
        return Ok(false);
    }
    if relation == OWNER {
        return Ok(facts.owner(object) == Some(actor)
            && (facts.is_collection(object)
                || any_create_before(facts.log, object, at, |c| Ok(finals.contains(c)))?));
    }
    path.push((object.clone(), relation.to_owned()));
    let found = final_member_step(facts, finals, at, actor, object, relation, path);
    path.pop();
    found
}

fn final_member_step<D>(
    facts: &Facts<'_, D>,
    finals: &BitSet,
    at: usize,
    actor: &D::Actor,
    object: &D::Object,
    relation: &str,
    path: &mut Vec<(D::Object, String)>,
) -> Result<bool>
where
    D: Domain,
{
    let log = facts.log;
    for &grant in log.grants_on(object, relation) {
        if !finals.contains(grant) || !log.precedes(grant, at) {
            continue;
        }
        let Action::Grant(tuple) = &log.op(grant).action else {
            continue;
        };
        if final_cancelled(facts, finals, at, grant, tuple) {
            continue;
        }
        let holds = match &tuple.subject {
            Subject::Actor(holder) => facts.context.holds(holder, actor),
            Subject::Userset {
                object: group,
                relation: member,
            } => {
                facts.follows_userset(at, object, relation, group, member)
                    && final_member(facts, finals, at, actor, group, member, path)?
            }
        };
        if holds {
            return Ok(true);
        }
    }
    Ok(false)
}

fn final_cancelled<D>(
    facts: &Facts<'_, D>,
    finals: &BitSet,
    at: usize,
    grant: usize,
    tuple: &Tuple<D>,
) -> bool
where
    D: Domain,
{
    let log = facts.log;
    log.revokes_of(tuple).iter().any(|&revoke| {
        finals.contains(revoke) && log.precedes(revoke, at) && !log.precedes(revoke, grant)
    })
}
