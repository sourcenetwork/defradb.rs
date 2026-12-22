//! The "expect none" commands of `alloy/doc_tiers.als` (DT1 to DT8, DT13)
//! over generated cases. Each case is a log of up to seven operations on one
//! document (its create by `DO`, grants and revocations of `writer`,
//! `editor` and `finalizer`, bumps), two revisions drawn from the shapes the
//! model allows, up to four blocks, and a peer holding a causally closed
//! part of the log and a parent-closed part of the blocks. The library must
//! agree with `spec` on every block, for the peer and for the whole, before
//! the command's predicate is checked on the spec.

use std::collections::BTreeSet;

use proptest::prelude::*;
use relationship_log::{
    Action, Context, DocBlock, Document, DocumentJudgement, Log, LogState, Operation, Outcome,
    Subject,
};

use super::policy::{context, Rules, CO, DO, RELATIONS, VERSION_2};
use super::spec::Spec;
use super::{block, COLLECTION, DOC};
use crate::common::{bump, create, grant, revoke, tuple, T};

const CASES: u32 = 1500;

/// A small deterministic generator, so a failing seed replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn subset<'a>(&mut self, items: &'a [String], percent: u64) -> Vec<&'a str> {
        items
            .iter()
            .filter(|_| self.chance(percent))
            .map(String::as_str)
            .collect()
    }
}

pub(super) struct Case {
    pub(super) first: Rules,
    pub(super) second: Rules,
    pub(super) tentative: bool,
    pub(super) ops: Vec<Operation<T>>,
    pub(super) blocks: Vec<DocBlock<T>>,
    peer_ops: BTreeSet<String>,
    peer_blocks: BTreeSet<String>,
}

fn rules(rng: &mut Rng) -> Rules {
    let mut manages = Vec::new();
    if rng.chance(50) {
        manages.push(("editor", "writer"));
    }
    if rng.chance(50) {
        manages.push(("finalizer", "editor"));
    }
    let writers = ["writer", "editor"]
        .into_iter()
        .filter(|_| rng.chance(60))
        .collect();
    Rules { manages, writers }
}

pub(super) fn case(seed: u64) -> Case {
    let mut rng = Rng(seed);
    let tentative = rng.chance(30);
    let mut ops: Vec<Operation<T>> = Vec::new();
    let mut ids: Vec<String> = Vec::new();
    if tentative {
        ops.push(grant("Gw", CO, &[], tuple(COLLECTION, "weak", DO)));
        ids.push("Gw".to_owned());
    }
    let count = 2 + rng.below(6);
    let create_at = rng.below(2);
    let users = ["U0", "U1"];
    for at in 0..count {
        let id = format!("O{at}");
        let parents: Vec<&str> = match ids.last() {
            Some(last) if rng.chance(60) => vec![last.as_str()],
            _ => rng.subset(&ids, 40),
        };
        let story = at > create_at && at <= create_at + 2 && rng.chance(50);
        let op = if story {
            let (relation, user) = if at == create_at + 1 {
                ("writer", "U0")
            } else {
                ("finalizer", "U1")
            };
            grant(&id, DO, &parents, tuple(DOC, relation, user))
        } else if at == create_at {
            create(&id, DO, &parents, DOC, COLLECTION)
        } else {
            match rng.below(20) {
                0..=2 => bump(
                    &id,
                    if rng.chance(80) { CO } else { "U0" },
                    &parents,
                    COLLECTION,
                    VERSION_2,
                ),
                3..=6 => {
                    let past = past(&ops, &parents);
                    let granted: Vec<_> = ops
                        .iter()
                        .filter(|op| past.contains(&op.id))
                        .filter_map(|op| match &op.action {
                            Action::Grant(t) => Some(t.clone()),
                            _ => None,
                        })
                        .collect();
                    if granted.is_empty() {
                        continue;
                    }
                    let t = granted[rng.below(granted.len())].clone();
                    let author = if t.relation == "finalizer" {
                        DO
                    } else {
                        [DO, "U0", "U1"][rng.below(3)]
                    };
                    revoke(&id, author, &parents, t)
                }
                _ => {
                    let relation = match rng.below(20) {
                        0..=8 => RELATIONS[0],
                        9..=11 => RELATIONS[1],
                        _ => RELATIONS[2],
                    };
                    let author = if relation == "finalizer" || rng.chance(70) {
                        DO
                    } else {
                        users[rng.below(2)]
                    };
                    grant(
                        &id,
                        author,
                        &parents,
                        tuple(DOC, relation, users[rng.below(2)]),
                    )
                }
            }
        };
        ids.push(id);
        ops.push(op);
    }
    let mut blocks: Vec<DocBlock<T>> = Vec::new();
    let mut block_ids: Vec<String> = Vec::new();
    for at in 0..1 + rng.below(4) {
        let id = format!("K{at}");
        let parents: Vec<&str> = match block_ids.last() {
            Some(last) if rng.chance(60) => vec![last.as_str()],
            _ => rng.subset(&block_ids, 40),
        };
        let mut pin: Vec<&str> = rng.subset(&ids, 20);
        if pin.is_empty() || rng.chance(50) {
            let late = ids.len() - 1 - rng.below(ids.len().min(3));
            pin.push(&ids[late]);
        }
        let author = [DO, "U0", "U1", "U0", "U1"][rng.below(5)];
        blocks.push(block(&id, author, &parents, &pin));
        block_ids.push(id);
    }
    // A peer: a causally closed part of the log holding the pins of a
    // parent-closed part of the blocks.
    let mut peer_blocks: BTreeSet<String> = BTreeSet::new();
    for b in &blocks {
        if rng.chance(60) && b.parents.iter().all(|p| peer_blocks.contains(p)) {
            peer_blocks.insert(b.id.clone());
        }
    }
    let mut seeds: Vec<&str> = rng.subset(&ids, 50);
    for b in blocks.iter().filter(|b| peer_blocks.contains(&b.id)) {
        seeds.extend(b.pin.iter().map(String::as_str));
    }
    let peer_ops = past(&ops, &seeds);
    let mut peer_ops = peer_ops;
    peer_ops.extend(seeds.iter().map(|s| (*s).to_owned()));
    Case {
        first: rules(&mut rng),
        second: rules(&mut rng),
        tentative,
        ops,
        blocks,
        peer_ops,
        peer_blocks,
    }
}

/// Every operation reachable from `heads` by parents, the heads excluded.
fn past(ops: &[Operation<T>], heads: &[&str]) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack: Vec<String> = heads
        .iter()
        .flat_map(|h| {
            ops.iter()
                .find(|op| op.id == *h)
                .map(|op| op.parents.clone())
                .unwrap_or_default()
        })
        .collect();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            if let Some(op) = ops.iter().find(|op| op.id == id) {
                stack.extend(op.parents.iter().cloned());
            }
        }
    }
    seen
}

fn library(
    ops: &[Operation<T>],
    held: &BTreeSet<String>,
    context: &Context<T>,
    blocks: &[DocBlock<T>],
) -> DocumentJudgement<T> {
    let ops: Vec<_> = ops
        .iter()
        .filter(|op| held.contains(&op.id))
        .cloned()
        .collect();
    LogState::new(Log::new(ops).expect("log"), context.clone())
        .expect("state")
        .judge_document(&Document {
            object: DOC.to_owned(),
            blocks: blocks.to_vec(),
        })
        .expect("judgement")
}

/// The spec and the library over one holding; returns the stored blocks.
fn agree(
    spec: &Spec<'_>,
    judged: &DocumentJudgement<T>,
    blocks: &[DocBlock<T>],
) -> BTreeSet<String> {
    let stored: BTreeSet<String> = judged
        .blocks
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Stored(_)))
        .map(|(id, _)| id.clone())
        .collect();
    // A refused block is held for what builds on it, as a refused operation is.
    let held: BTreeSet<String> = judged
        .blocks
        .iter()
        .filter(|(_, o)| matches!(o, Outcome::Stored(_) | Outcome::Refused(_)))
        .map(|(id, _)| id.clone())
        .collect();
    for b in blocks {
        let parents_held = b.parents.iter().all(|p| held.contains(p));
        match judged.blocks.get(&b.id).expect("judged") {
            Outcome::Waiting(_) => {
                assert!(!parents_held, "{} waits with its parents held", b.id)
            }
            Outcome::Refused(_) => {
                assert!(parents_held);
                assert!(!spec.intake(b), "{} refused, spec admits it", b.id);
            }
            Outcome::Stored(verdict) => {
                assert!(spec.intake(b), "{} stored, spec refuses it", b.id);
                assert_eq!(verdict.valid, spec.valid(b, &stored), "{} valid", b.id);
                assert_eq!(
                    verdict.stamp,
                    judged.exists && spec.counts(b, &stored),
                    "{} stamp",
                    b.id
                );
            }
        }
    }
    stored
}

struct Checked<'c> {
    whole: Spec<'c>,
    peer: Spec<'c>,
    stored: BTreeSet<String>,
    peer_stored: BTreeSet<String>,
    case: &'c Case,
}

fn check<F>(seed: u64, property: F)
where
    F: FnOnce(&Checked<'_>),
{
    let case = case(seed);
    let ctx = context(&case.first, &case.second, case.tentative);
    let all: BTreeSet<String> = case.ops.iter().map(|op| op.id.clone()).collect();
    let whole = Spec::new(
        &case.ops,
        &ctx,
        (&case.first, &case.second),
        &all,
        case.blocks.clone(),
    );
    let judged = library(&case.ops, &all, &ctx, &case.blocks);
    let stored = agree(&whole, &judged, &case.blocks);
    let peer_blocks: Vec<DocBlock<T>> = case
        .blocks
        .iter()
        .filter(|b| case.peer_blocks.contains(&b.id))
        .cloned()
        .collect();
    let peer = Spec::new(
        &case.ops,
        &ctx,
        (&case.first, &case.second),
        &case.peer_ops,
        peer_blocks.clone(),
    );
    let peer_judged = library(&case.ops, &case.peer_ops, &ctx, &peer_blocks);
    let peer_stored = agree(&peer, &peer_judged, &peer_blocks);
    property(&Checked {
        whole,
        peer,
        stored,
        peer_stored,
        case: &case,
    });
}

fn blocks<'c>(
    checked: &'c Checked<'_>,
    among: &'c BTreeSet<String>,
) -> impl Iterator<Item = &'c DocBlock<T>> {
    checked
        .case
        .blocks
        .iter()
        .filter(move |b| among.contains(&b.id))
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    /// The library equals the spec, for the whole and for a peer.
    #[test]
    fn library_agrees_with_the_model(seed in any::<u64>()) {
        check(seed, |_| {});
    }

    /// DT1: a stamp's standing is the same in its pinned view and in the
    /// whole log restricted to that view.
    #[test]
    fn dt1_stamp_standing_is_the_pinned_views(seed in any::<u64>()) {
        check(seed, |c| {
            let s = &c.whole;
            if !s.final_doc() { return; }
            for x in c.case.blocks.iter().filter(|b| s.pin_ok(b)) {
                let pinned = s.whole_valid().intersection(&s.view(x)).cloned().collect();
                assert_eq!(s.finalizer(s.pv(x), &x.author), s.finalizer(&pinned, &x.author), "{}", x.id);
            }
        });
    }

    /// DT2: with the same blocks, a counting stamp's own data and what it
    /// vouches for keep their verdict as the peer's log grows.
    #[test]
    fn dt2_stamped_verdict_follows_no_log(seed in any::<u64>()) {
        check(seed, |c| {
            if !c.whole.final_doc() || c.peer_stored != c.stored { return; }
            for x in blocks(c, &c.stored) {
                let s = &c.whole;
                let stamped = (s.counts(x, &c.stored) && s.writer(s.pv(x), &x.author, &s.view(x)))
                    || s.vouched(x, &c.stored);
                if stamped {
                    assert_eq!(c.peer.valid(x, &c.stored), s.valid(x, &c.stored), "{}", x.id);
                }
            }
        });
    }

    /// DT3: the owner's blocks keep their verdict as the peer receives
    /// more operations or blocks, in a document whose create is final.
    #[test]
    fn dt3_owner_blocks_keep_their_verdict(seed in any::<u64>()) {
        check(seed, |c| {
            if !c.peer.final_doc() { return; }
            for x in blocks(c, &c.peer_stored).filter(|b| b.author == DO) {
                assert_eq!(c.peer.valid(x, &c.peer_stored), c.whole.valid(x, &c.stored), "{}", x.id);
            }
        });
    }

    /// DT4: a stamp stops counting only when the owner revoked its author's
    /// finalize.
    #[test]
    fn dt4_no_cut_without_revocation(seed in any::<u64>()) {
        check(seed, |c| {
            if !c.peer.final_doc() { return; }
            for x in blocks(c, &c.peer_stored) {
                if c.peer.counts(x, &c.peer_stored) && !c.whole.counts(x, &c.stored) {
                    assert!(c.case.ops.iter().any(|op| op.author == DO
                        && matches!(&op.action, Action::Revoke(t) if t.relation == "finalizer"
                            && t.subject == Subject::Actor(x.author.clone()))), "{}", x.id);
                }
            }
        });
    }

    /// DT5: a revoked finalizer's stamp beside a stamp that saw the
    /// revocation does not count.
    #[test]
    fn dt5_cut_stamps_do_not_count(seed in any::<u64>()) {
        check(seed, |c| {
            let s = &c.whole;
            for x in blocks(c, &c.stored) {
                if s.stamps(x) && s.cut(x, &c.stored) {
                    assert!(!s.counts(x, &c.stored));
                }
            }
        });
    }

    /// DT6: a non-owner who is not a writer in the whole log has no valid
    /// data that no counting stamp vouches for.
    #[test]
    fn dt6_revoked_writer_unvouched_is_void(seed in any::<u64>()) {
        check(seed, |c| {
            let s = &c.whole;
            for x in blocks(c, &c.stored).filter(|b| b.author != DO) {
                if !s.writer(s.whole_valid(), &x.author, s.held())
                    && !s.counts(x, &c.stored) && !s.vouched(x, &c.stored)
                {
                    assert!(!s.valid(x, &c.stored), "{}", x.id);
                }
            }
        });
    }

    /// DT7: no block is valid while the document's create is void; and the
    /// library says the document does not exist.
    #[test]
    fn dt7_nothing_valid_under_a_void_create(seed in any::<u64>()) {
        check(seed, |c| {
            let ctx = context(&c.case.first, &c.case.second, c.case.tentative);
            let all = c.case.ops.iter().map(|op| op.id.clone()).collect();
            let judged = library(&c.case.ops, &all, &ctx, &c.case.blocks);
            if !judged.exists {
                assert_eq!(judged.valid().count(), 0);
            }
        });
    }

    /// DT8: in a document whose create is tentative, every valid block's
    /// author is a writer in the whole log.
    #[test]
    fn dt8_no_finality_in_a_tentative_document(seed in any::<u64>()) {
        check(seed, |c| {
            let s = &c.whole;
            if s.final_doc() { return; }
            for x in blocks(c, &c.stored) {
                if s.valid(x, &c.stored) {
                    assert!(s.writer(s.whole_valid(), &x.author, s.held()), "{}", x.id);
                }
            }
        });
    }

    /// DT13: in a document whose create is final, the owner's blocks are
    /// valid.
    #[test]
    fn dt13_final_document_keeps_owner_blocks(seed in any::<u64>()) {
        check(seed, |c| {
            let s = &c.whole;
            if !s.final_doc() { return; }
            for x in blocks(c, &c.stored).filter(|b| b.author == DO) {
                assert!(s.valid(x, &c.stored), "{}", x.id);
            }
        });
    }
}

/// The generated cases reach what the properties are about: every kind of
/// outcome, blocks judged on a refused parent, data that stands only because
/// a stamp vouches for it, cut stamps, and tentative documents with blocks.
#[test]
fn the_cases_cover_every_behaviour() {
    let mut seen = std::collections::BTreeMap::<&str, usize>::new();
    for seed in 0..20_000u64 {
        let case = case(seed);
        let ctx = context(&case.first, &case.second, case.tentative);
        let all: BTreeSet<String> = case.ops.iter().map(|op| op.id.clone()).collect();
        let spec = Spec::new(
            &case.ops,
            &ctx,
            (&case.first, &case.second),
            &all,
            case.blocks.clone(),
        );
        let judged = library(&case.ops, &all, &ctx, &case.blocks);
        let stored: BTreeSet<String> = judged
            .blocks
            .iter()
            .filter(|(_, o)| matches!(o, Outcome::Stored(_)))
            .map(|(id, _)| id.clone())
            .collect();
        for b in &case.blocks {
            let kind = match judged.blocks.get(&b.id).expect("judged") {
                Outcome::Waiting(_) => "waiting",
                Outcome::Refused(_) => "refused",
                Outcome::Stored(v) if v.valid && b.author != DO => "valid by another",
                Outcome::Stored(v) if v.valid => "valid by the owner",
                Outcome::Stored(_) => "void",
            };
            *seen.entry(kind).or_default() += 1;
            let on_refused = b
                .parents
                .iter()
                .any(|p| matches!(judged.blocks.get(p), Some(Outcome::Refused(_))));
            if on_refused && kind != "waiting" {
                *seen.entry("judged on a refused block").or_default() += 1;
            }
            if !stored.contains(&b.id) {
                continue;
            }
            if spec.valid(b, &stored)
                && !spec.writer(spec.whole_valid(), &b.author, spec.held())
                && spec.vouched(b, &stored)
            {
                *seen.entry("valid only by vouching").or_default() += 1;
            }
            if spec.cut(b, &stored) {
                *seen.entry("cut").or_default() += 1;
            }
            if !spec.final_doc() && spec.valid(b, &stored) {
                *seen.entry("valid in a tentative document").or_default() += 1;
            }
            if spec.final_doc() && !spec.valid(b, &stored) && b.author != DO {
                *seen.entry("void in a final document").or_default() += 1;
            }
        }
    }
    // Every operation is held here, so nothing waits: a refused parent is
    // held, and waiting is shown by the instances.
    for kind in [
        "judged on a refused block",
        "refused",
        "valid by another",
        "valid by the owner",
        "void",
        "valid only by vouching",
        "cut",
        "valid in a tentative document",
        "void in a final document",
    ] {
        assert!(
            seen.get(kind).copied().unwrap_or(0) >= 3,
            "too few cases of {kind}: {seen:?}"
        );
    }
}
