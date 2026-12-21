use std::collections::{BTreeMap, BTreeSet};

use super::block::{DocBlock, Document, DocumentJudgement, Outcome, Refusal, Verdict, Wait};
use super::standing::Standing;
use crate::bitset::BitSet;
use crate::evaluator::{Evaluator, Judged};
use crate::view::View;
use crate::{Action, Domain, Result, Subject, Tuple, FINALIZE, WRITE};

/// A block that passed intake.
struct Stored<'d, D>
where
    D: Domain,
{
    block: &'d DocBlock<D>,
    /// Its pinned view.
    members: BitSet,
    /// Every block beneath it.
    beneath: BTreeSet<&'d D::BlockId>,
    /// Its author is a writer in its pinned view.
    writer: bool,
    /// Its author is a finalizer in its pinned view.
    finalizer: bool,
}

/// What every block of `document` is, given the log `evaluator` judges and
/// `whole`, the log's valid set.
pub(crate) fn judge<D>(
    evaluator: &Evaluator<'_, D>,
    whole: &BitSet,
    document: &Document<D>,
) -> Result<DocumentJudgement<D>>
where
    D: Domain,
{
    let judged = evaluator.judged();
    let facts = &judged.facts;
    let log = evaluator.log();
    let object = &document.object;
    let owner = facts.owner(object).cloned();
    let final_create = log
        .creates_of(object)
        .iter()
        .any(|&create| facts.bound(create) && judged.finality.finals.contains(create));
    let all = evaluator.all();
    let exists = whole_standing(&judged, &all, whole).exists(object)?;

    let blocks: BTreeMap<&D::BlockId, &DocBlock<D>> =
        document.blocks.iter().map(|b| (&b.id, b)).collect();
    let mut outcomes: BTreeMap<D::BlockId, Outcome<D>> = BTreeMap::new();
    let mut held: Vec<Stored<'_, D>> = Vec::new();
    let mut position: BTreeMap<&D::BlockId, usize> = BTreeMap::new();
    // A refused block is held for what builds on it, as a refused operation
    // is: a block on it is judged on its own merits, and sees through it to
    // what lies beneath. It is never valid and vouches for nothing.
    let mut refused: BTreeMap<&D::BlockId, (BitSet, BTreeSet<&D::BlockId>)> = BTreeMap::new();

    for id in causal_order(&blocks) {
        let block = blocks[id];
        if let Some(missing) = block.pin.iter().find(|op| log.position(op).is_none()) {
            outcomes.insert(
                id.clone(),
                Outcome::Waiting(Wait::Operation(missing.clone())),
            );
            continue;
        }
        if let Some(parent) = block
            .parents
            .iter()
            .find(|p| !position.contains_key(p) && !refused.contains_key(p))
        {
            outcomes.insert(id.clone(), Outcome::Waiting(Wait::Block(parent.clone())));
            continue;
        }
        let members = evaluator.members(&block.pin)?;
        let mut beneath = BTreeSet::new();
        for parent in &block.parents {
            let below = match position.get(parent) {
                Some(&at) => &held[at].beneath,
                None => &refused[parent].1,
            };
            beneath.insert(parent);
            beneath.extend(below.iter().copied());
        }
        let shrinks = block.parents.iter().find(|parent| {
            let pinned = match position.get(parent) {
                Some(&at) => &held[at].members,
                None => &refused[parent].0,
            };
            !pinned.is_subset(&members)
        });
        let refusal = if let Some(parent) = shrinks {
            Some(Refusal::PinShrinks {
                parent: parent.clone(),
            })
        } else if block.delete && owner.as_ref() != Some(&block.author) {
            Some(Refusal::DeleteByOther)
        } else {
            None
        };
        if let Some(refusal) = refusal {
            outcomes.insert(id.clone(), Outcome::Refused(refusal));
            refused.insert(id, (members, beneath));
            continue;
        }
        let (writer, finalizer) = {
            let mut view = View::new(&judged, evaluator.intake(), &members);
            let mut standing = Standing {
                judged: &judged,
                view: &members,
                set: |at| view.valid(at),
            };
            (
                standing.holds(&block.author, object, WRITE)?,
                standing.holds(&block.author, object, FINALIZE)?,
            )
        };
        if !(writer || (final_create && finalizer)) {
            outcomes.insert(id.clone(), Outcome::Refused(Refusal::NoStanding));
            refused.insert(id, (members, beneath));
            continue;
        }
        position.insert(id, held.len());
        held.push(Stored {
            block,
            members,
            beneath,
            writer,
            finalizer,
        });
    }

    let stamps: Vec<bool> = held
        .iter()
        .map(|stored| final_create && stored.finalizer)
        .collect();
    let mut counts = Vec::with_capacity(held.len());
    for at in 0..held.len() {
        let cut = cut(
            evaluator,
            &judged,
            &held,
            &stamps,
            at,
            owner.as_ref(),
            object,
        )?;
        counts.push(stamps[at] && !cut);
    }
    for (at, stored) in held.iter().enumerate() {
        let own = counts[at] && stored.writer;
        let valid = exists
            && (own
                || vouched(evaluator, &judged, &held, &counts, at, object)?
                || tentative_writer(&judged, whole, &all, stored, object)?);
        outcomes.insert(
            stored.block.id.clone(),
            Outcome::Stored(Verdict {
                valid,
                stamp: exists && counts[at],
            }),
        );
    }
    Ok(DocumentJudgement {
        exists,
        final_create,
        owner,
        blocks: outcomes,
    })
}

fn whole_standing<'s, 'a, D>(
    judged: &'s Judged<'a, D>,
    view: &'s BitSet,
    valid: &'s BitSet,
) -> Standing<'s, 'a, D, impl FnMut(usize) -> Result<bool> + 's>
where
    D: Domain,
{
    Standing {
        judged,
        view,
        set: move |at| Ok(valid.contains(at)),
    }
}

/// Ordinary data: its author is a writer in the whole log, and in its pinned
/// view counting only what is valid in the whole log.
fn tentative_writer<D>(
    judged: &Judged<'_, D>,
    whole: &BitSet,
    all: &BitSet,
    stored: &Stored<'_, D>,
    object: &D::Object,
) -> Result<bool>
where
    D: Domain,
{
    let author = &stored.block.author;
    let members = &stored.members;
    let pinned = Standing {
        judged,
        view: members,
        set: |at| Ok(whole.contains(at) && members.contains(at)),
    }
    .holds(author, object, WRITE)?;
    Ok(pinned && whole_standing(judged, all, whole).holds(author, object, WRITE)?)
}

/// Whether a counting stamp above the block at `at` accepts its author as a
/// writer in the stamp's pinned view.
fn vouched<D>(
    evaluator: &Evaluator<'_, D>,
    judged: &Judged<'_, D>,
    held: &[Stored<'_, D>],
    counts: &[bool],
    at: usize,
    object: &D::Object,
) -> Result<bool>
where
    D: Domain,
{
    let block = &held[at].block;
    for (above, stamp) in held.iter().enumerate() {
        if !counts[above] || !stamp.beneath.contains(&block.id) {
            continue;
        }
        let mut view = View::new(judged, evaluator.intake(), &stamp.members);
        let writer = Standing {
            judged,
            view: &stamp.members,
            set: |op| view.valid(op),
        }
        .holds(&block.author, object, WRITE)?;
        if writer {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether the stamp at `at` is cut: another stamp, which does not have it
/// beneath, holds in its pinned view a valid revocation by the owner of its
/// author's finalize that the stamp had not seen.
fn cut<D>(
    evaluator: &Evaluator<'_, D>,
    judged: &Judged<'_, D>,
    held: &[Stored<'_, D>],
    stamps: &[bool],
    at: usize,
    owner: Option<&D::Actor>,
    object: &D::Object,
) -> Result<bool>
where
    D: Domain,
{
    let Some(owner) = owner else {
        return Ok(false);
    };
    if !stamps[at] {
        return Ok(false);
    }
    let x = &held[at];
    let log = evaluator.log();
    let facts = &judged.facts;
    for (other, m) in held.iter().enumerate() {
        if other == at || !stamps[other] || m.beneath.contains(&x.block.id) {
            continue;
        }
        let relations: Vec<String> = facts
            .home(object)
            .and_then(|home| facts.revision_in(home, |bump| m.members.contains(bump)))
            .map(|index| facts.context.revision(index))
            .zip(facts.resource(object))
            .and_then(|(revision, resource)| revision.resources.get(resource))
            .and_then(|rules| rules.expressions.get(FINALIZE))
            .map(|expr| expr.relations().into_iter().map(str::to_owned).collect())
            .unwrap_or_default();
        let mut view = View::new(judged, evaluator.intake(), &m.members);
        for relation in relations {
            let tuple = Tuple {
                object: object.clone(),
                relation,
                subject: Subject::Actor(x.block.author.clone()),
            };
            for &revoke in log.revokes_of(&tuple) {
                let by_owner = log.op(revoke).author == *owner;
                if by_owner
                    && matches!(log.op(revoke).action, Action::Revoke(_))
                    && !x.members.contains(revoke)
                    && view.valid(revoke)?
                {
                    return Ok(true);
                }
            }
        }
    }
    Ok(false)
}

/// The blocks, each after every parent the document holds: Kahn's algorithm,
/// always taking the least ready ID.
fn causal_order<'d, D>(blocks: &BTreeMap<&'d D::BlockId, &'d DocBlock<D>>) -> Vec<&'d D::BlockId>
where
    D: Domain,
{
    let mut waiting: BTreeMap<&D::BlockId, usize> = BTreeMap::new();
    let mut children: BTreeMap<&D::BlockId, Vec<&D::BlockId>> = BTreeMap::new();
    for (&id, block) in blocks {
        let mut parents: Vec<&D::BlockId> = block
            .parents
            .iter()
            .filter(|p| blocks.contains_key(p))
            .collect();
        parents.sort();
        parents.dedup();
        waiting.insert(id, parents.len());
        for parent in parents {
            children.entry(parent).or_default().push(id);
        }
    }
    let mut ready: BTreeSet<&D::BlockId> = waiting
        .iter()
        .filter(|(_, &count)| count == 0)
        .map(|(&id, _)| id)
        .collect();
    let mut order = Vec::with_capacity(blocks.len());
    while let Some(id) = ready.pop_first() {
        order.push(id);
        for &child in children.get(id).into_iter().flatten() {
            let count = waiting.get_mut(child).expect("every child is a block");
            *count -= 1;
            if *count == 0 {
                ready.insert(child);
            }
        }
    }
    order
}

/// Whether `actor` holds `permission` on `object` in the whole log.
pub(crate) fn holds_in_whole<D>(
    evaluator: &Evaluator<'_, D>,
    whole: &BitSet,
    object: &D::Object,
    actor: &D::Actor,
    permission: &str,
) -> Result<bool>
where
    D: Domain,
{
    let judged = evaluator.judged();
    let all = evaluator.all();
    let mut standing = whole_standing(&judged, &all, whole);
    standing.holds(actor, object, permission)
}

/// Whether `actor` holds `permission` on `object` in the view `pin` is the
/// causal past of, as intake decides a block's standing there.
pub(crate) fn holds_in_pin<D>(
    evaluator: &Evaluator<'_, D>,
    pin: &[D::OpId],
    object: &D::Object,
    actor: &D::Actor,
    permission: &str,
) -> Result<bool>
where
    D: Domain,
{
    let judged = evaluator.judged();
    let members = evaluator.members(pin)?;
    let mut view = View::new(&judged, evaluator.intake(), &members);
    let mut standing = Standing {
        judged: &judged,
        view: &members,
        set: |at| view.valid(at),
    };
    standing.holds(actor, object, permission)
}
