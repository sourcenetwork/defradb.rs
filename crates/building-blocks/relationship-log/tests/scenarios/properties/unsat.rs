//! The models' "expect none" commands, as predicates that must find nothing
//! in a solved log. Each says which commands it stands for; where a command
//! of `tiers.als` and one of `linked_create*.als` say the same thing, the
//! more general form is checked.

use super::solved::Solved;
use super::spec::{has, Act};

fn ops(s: &Solved<'_>) -> std::ops::Range<usize> {
    0..s.spec.len()
}

fn obj_of(s: &Solved<'_>, x: usize) -> Option<usize> {
    s.spec.edit(x).map(|(obj, ..)| obj)
}

/// Every object above `obj` through parents and second links.
fn above(s: &Solved<'_>, obj: usize) -> Vec<usize> {
    let mut found: Vec<usize> = Vec::new();
    let mut todo: Vec<usize> = s.spec.up(obj).collect();
    while let Some(at) = todo.pop() {
        if !found.contains(&at) {
            found.push(at);
            todo.extend(s.spec.up(at));
        }
    }
    found
}

fn has_create(s: &Solved<'_>, set: u64, obj: usize) -> bool {
    s.spec.is_root(obj)
        || ops(s).any(|c| has(set, c) && s.spec.is_create(c) && obj_of(s, c) == Some(obj))
}

/// T3, LC3: a final operation the plain rules refuse in its own past, with
/// no revocation and no bump there.
pub fn final_without_authority(s: &Solved<'_>) {
    for x in ops(s).filter(|&x| has(s.finals, x)) {
        let quiet = ops(s)
            .filter(|&y| has(s.spec.past[x], y))
            .all(|y| !s.spec.is_revoke(y) && !matches!(s.spec.model.ops[y].act, Act::Bump { .. }));
        if quiet {
            assert!(s.spec.authorized(s.intake[x], x), "final {x} unauthorized");
        }
    }
}

/// T4, LC4, LA3: a final create with an object above it that has no final
/// create in the create's past.
pub fn final_chain_broken(s: &Solved<'_>) {
    for c in ops(s).filter(|&c| has(s.finals, c) && s.spec.is_create(c)) {
        let obj = obj_of(s, c).expect("create");
        for a in above(s, obj) {
            assert!(
                has_create(s, s.finals & s.spec.past[c], a),
                "final create {c} has no final create of {a} beneath"
            );
        }
    }
}

/// T5, LC9, LA5: a final operation void in a peer's view or in the whole log.
pub fn final_void(s: &Solved<'_>) {
    assert_eq!(s.finals & !s.valid, 0, "a final operation is void");
    for (view, valid) in &s.views {
        assert_eq!(s.finals & view & !valid, 0, "final void in view {view:#b}");
    }
}

/// T6: the owner of an object with a final create, or of a collection,
/// refused at intake on their own object.
pub fn final_owner_locked_out(s: &Solved<'_>) {
    for x in ops(s).filter(|&x| !s.spec.is_create(x)) {
        let Some((obj, ..)) = s.spec.edit(x) else {
            continue;
        };
        let owner = s.spec.author(x) == s.spec.model.objs[obj].creator;
        if owner && has_create(s, s.finals & s.spec.past[x], obj) {
            assert!(has(s.admitted, x), "final owner's {x} refused");
        }
    }
}

/// T7, LC5: a tentative operation standing although a valid revocation of
/// every grant it could rely on had not seen it.
pub fn tentative_survives_revocation(s: &Solved<'_>) {
    for x in ops(s).filter(|&x| has(s.valid & !s.finals, x)) {
        let Some((obj, ..)) = s.spec.edit(x) else {
            continue;
        };
        let author = s.spec.author(x);
        if author == s.spec.model.objs[obj].creator && !s.spec.is_create(x) {
            continue;
        }
        for v in ops(s).filter(|&v| has(s.valid, v) && s.spec.is_revoke(v)) {
            let (_, _, subj, _) = s.spec.edit(v).expect("revoke");
            if subj != author || has(s.spec.past[v], x) {
                continue;
            }
            let all_cancelled = ops(s)
                .filter(|&g| g != x && s.spec.is_grant(g) && has(s.spec.past[x], g))
                .filter(|&g| s.spec.edit(g).is_some_and(|(_, _, gs, _)| gs == author))
                .all(|g| s.spec.cancels(v, g));
            assert!(
                !all_cancelled,
                "{x} stands although {v} withdrew all it relied on"
            );
        }
    }
}

/// LA6: a create through two links standing, tentative, although on one of
/// them a valid revocation of every grant it could rely on had not seen it.
pub fn tentative_survives_revocation_on_one_link(s: &Solved<'_>) {
    for c in ops(s).filter(|&c| has(s.valid & !s.finals, c) && s.spec.is_create(c)) {
        let obj = obj_of(s, c).expect("create");
        if s.spec.model.objs[obj].parent2.is_none() {
            continue;
        }
        let author = s.spec.author(c);
        let links: Vec<usize> = s.spec.up(obj).collect();
        for v in ops(s).filter(|&v| has(s.valid, v) && s.spec.is_revoke(v)) {
            let (vobj, _, subj, _) = s.spec.edit(v).expect("revoke");
            if !links.contains(&vobj) || subj != author || has(s.spec.past[v], c) {
                continue;
            }
            let all_cancelled = ops(s)
                .filter(|&g| s.spec.is_grant(g))
                .filter(|&g| {
                    s.spec
                        .edit(g)
                        .is_some_and(|(go, _, gs, _)| go == vobj && gs == author)
                })
                .all(|g| s.spec.cancels(v, g));
            assert!(!all_cancelled, "{c} stands although {v} withdrew its link");
        }
    }
}

/// T8, LC6: a tentative operation under the first revision standing although
/// a bump of its collection had not seen it.
pub fn tentative_survives_bump(s: &Solved<'_>) {
    for x in ops(s).filter(|&x| has(s.valid & !s.finals, x)) {
        if s.spec.newer(x) {
            continue;
        }
        let bumps = s.spec.bumps_for(x);
        assert!(
            !ops(s).any(|b| has(bumps, b) && !has(s.spec.past[b], x)),
            "{x} stands although a bump had not seen it"
        );
    }
}

/// T9, LC7, LA7: an operation refused at intake valid in the whole log.
pub fn refused_at_intake_later_valid(s: &Solved<'_>) {
    assert_eq!(s.valid & !s.admitted, 0, "a refused operation is valid");
}

/// T10, LC8, LA4: a valid operation on an object with a void or missing
/// create, its own or one above it through either link.
pub fn valid_under_void_create(s: &Solved<'_>) {
    for x in ops(s).filter(|&x| has(s.valid, x)) {
        let Some(obj) = obj_of(s, x) else {
            continue;
        };
        let mut chain = above(s, obj);
        chain.push(obj);
        for a in chain {
            assert!(
                has_create(s, s.valid, a),
                "{x} valid under the void create of {a}"
            );
        }
    }
}

/// T11: a bump by anyone but the collection's owner valid.
pub fn bump_by_other(s: &Solved<'_>) {
    for b in ops(s).filter(|&b| has(s.valid, b)) {
        if let Act::Bump { .. } = s.spec.model.ops[b].act {
            assert!(
                has(s.spec.bumps, b),
                "{b}, a bump by someone else, is valid"
            );
        }
    }
}

/// T17: without a bump, an operation void in a peer's view that counts in
/// the whole log.
pub fn void_revives_without_bump(s: &Solved<'_>) {
    for (view, valid) in &s.views {
        assert_eq!(
            view & !valid & s.valid,
            0,
            "void in view {view:#b}, valid in the whole log"
        );
    }
}
