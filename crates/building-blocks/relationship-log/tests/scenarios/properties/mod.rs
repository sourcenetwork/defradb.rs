//! Every "expect none" command of the adopted models, as a property over
//! generated logs. Each case is solved by brute force from the models'
//! predicates (`spec`) and by the library, and the two must give the same
//! single final set, intake verdicts, valid set and peer-view valid sets
//! before the command's own predicate is checked.

mod generate;
mod mapping;
mod solved;
mod spec;
mod unsat;

use proptest::prelude::*;

use generate::Limits;
use solved::{case, solve, Solved};

const CASES: u32 = 2000;

const MODELS: Limits = Limits {
    roots: 2,
    max_ops: 9,
    bumps: true,
};

/// `tiers.als` T17: one collection, no bump, six operations.
const TIERS_NO_BUMP: Limits = Limits {
    roots: 1,
    max_ops: 6,
    bumps: false,
};

fn run<F>(seed: u64, limits: Limits, check: F)
where
    F: FnOnce(&Solved<'_>),
{
    let generated = case(seed, limits);
    let solved = solve(&generated);
    check(&solved);
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(CASES))]

    /// T1, LC1, LA1, PF1 (one log, one valid set) and T2, LC2, LA2 (one
    /// final set), with the library giving that one answer, in every view.
    #[test]
    fn t1_t2_lc1_lc2_la1_la2_one_answer(seed in any::<u64>()) {
        run(seed, MODELS, |_| {});
    }

    #[test]
    fn t3_lc3_final_without_authority(seed in any::<u64>()) {
        run(seed, MODELS, unsat::final_without_authority);
    }

    #[test]
    fn t4_lc4_la3_final_chain_broken(seed in any::<u64>()) {
        run(seed, MODELS, unsat::final_chain_broken);
    }

    #[test]
    fn t5_lc9_la5_final_void(seed in any::<u64>()) {
        run(seed, MODELS, unsat::final_void);
    }

    #[test]
    fn t6_final_owner_locked_out(seed in any::<u64>()) {
        run(seed, MODELS, unsat::final_owner_locked_out);
    }

    #[test]
    fn t7_lc5_tentative_survives_revocation(seed in any::<u64>()) {
        run(seed, MODELS, unsat::tentative_survives_revocation);
    }

    #[test]
    fn la6_tentative_survives_revocation_on_one_link(seed in any::<u64>()) {
        run(seed, MODELS, unsat::tentative_survives_revocation_on_one_link);
    }

    #[test]
    fn t8_lc6_tentative_survives_bump(seed in any::<u64>()) {
        run(seed, MODELS, unsat::tentative_survives_bump);
    }

    #[test]
    fn t9_lc7_la7_refused_at_intake_later_valid(seed in any::<u64>()) {
        run(seed, MODELS, unsat::refused_at_intake_later_valid);
    }

    #[test]
    fn t10_lc8_la4_valid_under_void_create(seed in any::<u64>()) {
        run(seed, MODELS, unsat::valid_under_void_create);
    }

    #[test]
    fn t11_bump_by_other(seed in any::<u64>()) {
        run(seed, MODELS, unsat::bump_by_other);
    }

    #[test]
    fn t17_void_revives_without_bump(seed in any::<u64>()) {
        run(seed, TIERS_NO_BUMP, unsat::void_revives_without_bump);
    }
}

/// The properties above say nothing if the generator never reaches the
/// cases they are about. Over fixed seeds it must produce tentative
/// operations that stand, operations admitted at intake and void later,
/// tentative and void creates, and creates through two links that count.
#[test]
fn generated_logs_reach_every_case_the_properties_are_about() {
    let mut tentative = 0;
    let mut voided = 0;
    let mut tentative_creates = 0;
    let mut void_creates = 0;
    let mut two_link_creates = 0;
    let mut owner_link_creates = 0;
    for seed in 0..400 {
        let generated = case(seed, MODELS);
        let s = solve(&generated);
        for x in 0..s.spec.len() {
            let create = s.spec.is_create(x);
            let stands = spec::has(s.valid, x);
            let fin = spec::has(s.finals, x);
            tentative += usize::from(stands && !fin);
            voided += usize::from(spec::has(s.admitted, x) && !stands);
            tentative_creates += usize::from(create && stands && !fin);
            void_creates += usize::from(create && spec::has(s.admitted, x) && !stands);
            let two = s
                .spec
                .edit(x)
                .is_some_and(|(o, ..)| generated.model.objs[o].parent2.is_some());
            two_link_creates += usize::from(create && stands && two);
            let owns_link = s.spec.edit(x).is_some_and(|(o, ..)| {
                s.spec.up(o).any(|p| {
                    !s.spec.is_root(p) && generated.model.objs[p].creator == s.spec.author(x)
                })
            });
            owner_link_creates += usize::from(create && stands && owns_link);
        }
    }
    assert!(
        owner_link_creates > 10,
        "{owner_link_creates} creates by the owner of a linked document"
    );
    assert!(tentative > 100, "{tentative} tentative operations stand");
    assert!(voided > 30, "{voided} admitted operations are void");
    assert!(
        tentative_creates > 50,
        "{tentative_creates} tentative creates"
    );
    assert!(void_creates > 15, "{void_creates} void creates");
    assert!(
        two_link_creates > 5,
        "{two_link_creates} creates through two links"
    );
}
