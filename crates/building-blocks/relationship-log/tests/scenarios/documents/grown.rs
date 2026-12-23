//! A log grown one operation at a time judges as the same log built at
//! once: every operation's validity, finality and intake, and every block of
//! the document.

use proptest::prelude::*;
use relationship_log::{Action, Added, Document, Log, LogState, Outcome};

use super::policy::context;
use super::properties::case;
use super::DOC;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    #[test]
    fn a_grown_log_judges_as_one_built_at_once(seed in any::<u64>()) {
        let case = case(seed);
        let ctx = context(&case.first, &case.second, case.tentative);
        let built = LogState::new(Log::new(case.ops.clone()).expect("log"), ctx.clone()).expect("state");
        let mut grown = LogState::new(Log::new(Vec::new()).expect("log"), ctx).expect("state");
        for op in &case.ops {
            let id = op.id.clone();
            match grown.add(op.clone(), None).expect("added") {
                Added::Again | Added::Withdrew { .. } => {}
                Added::One { admitted, valid, is_final, .. } => {
                    prop_assert_eq!(admitted, !grown.refused(&id));
                    prop_assert_eq!(valid, grown.valid(&id));
                    prop_assert_eq!(is_final, grown.is_final(&id));
                }
            }
        }
        prop_assert_eq!(built.evaluation().expect("built"), grown.evaluation().expect("grown"));
        let document = Document { object: DOC.to_owned(), blocks: case.blocks.clone() };
        prop_assert_eq!(
            built.judge_document(&document).expect("built"),
            grown.judge_document(&document).expect("grown")
        );
    }
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1500))]

    /// A grant or a first create judged alone changes the verdicts of no
    /// document outside the objects it reaches: a node that owes only those
    /// documents a judgement misses no verdict. Blocks still waiting for an
    /// operation are released by its arrival, not judged again, and are left
    /// out.
    #[test]
    fn a_grant_or_create_changes_only_the_documents_it_reaches(seed in any::<u64>()) {
        let case = case(seed);
        let ctx = context(&case.first, &case.second, case.tentative);
        let document = Document { object: DOC.to_owned(), blocks: case.blocks.clone() };
        let mut grown = LogState::new(Log::new(Vec::new()).expect("log"), ctx).expect("state");
        for op in &case.ops {
            let before = grown.judge_document(&document).expect("before");
            let named = match &op.action {
                Action::Grant(tuple) => Some(tuple.object.clone()),
                Action::Create(create) => Some(create.object.clone()),
                Action::Revoke(_) | Action::Bump(_) => None,
            };
            let added = grown.add(op.clone(), None).expect("added");
            let (Some(named), Added::One { .. }) = (named, added) else {
                continue;
            };
            if grown.reaching([&named]).contains(DOC) {
                continue;
            }
            let after = grown.judge_document(&document).expect("after");
            prop_assert_eq!(
                (before.exists, before.final_create, &before.owner),
                (after.exists, after.final_create, &after.owner),
                "{:?}", op
            );
            for (block, outcome) in &before.blocks {
                if matches!(outcome, Outcome::Waiting(_)) {
                    continue;
                }
                prop_assert_eq!(Some(outcome), after.blocks.get(block), "{:?} {:?}", op, block);
            }
        }
    }
}
