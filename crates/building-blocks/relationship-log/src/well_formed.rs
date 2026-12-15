use crate::bitset::BitSet;
use crate::creates::any_create_before;
use crate::facts::Facts;
use crate::{Action, Domain, Result, Subject};

/// What an operation must be to count at all, whoever wrote it: about a known
/// collection or object, naming a relation the revision in force declares, to
/// a subject that relation accepts. A create must be by the object's creator. A grant of an authority relation to a
/// userset must name an object of the same owner whose create is final.
pub(crate) fn well_formed<D>(facts: &Facts<'_, D>, finals: &BitSet, at: usize) -> Result<bool>
where
    D: Domain,
{
    let op = facts.log.op(at);
    let tuple = match &op.action {
        Action::Bump(bump) => return Ok(facts.is_collection(&bump.collection)),
        Action::Create(create) => {
            return Ok(facts.bound(at)
                && !facts.is_collection(&create.object)
                && facts.is_collection(&create.collection))
        }
        Action::Grant(tuple) | Action::Revoke(tuple) => tuple,
    };
    let (Some(resource), Some(revision)) = (facts.resource(&tuple.object), facts.revision(at))
    else {
        return Ok(false);
    };
    let Some(rules) = revision.relation(resource, &tuple.relation) else {
        return Ok(false);
    };
    if matches!(op.action, Action::Revoke(_)) {
        return Ok(true);
    }
    match &tuple.subject {
        Subject::Actor(_) => Ok(rules.accepts_actor),
        Subject::Userset { object, relation } => {
            let Some(group_resource) = facts.resource(object) else {
                return Ok(false);
            };
            if !rules.accepts_userset(group_resource, relation) {
                return Ok(false);
            }
            if !rules.authority {
                return Ok(true);
            }
            if facts.owner(object) != facts.owner(&tuple.object) {
                return Ok(false);
            }
            Ok(facts.is_collection(object)
                || any_create_before(facts.log, object, at, |c| Ok(finals.contains(c)))?)
        }
    }
}
