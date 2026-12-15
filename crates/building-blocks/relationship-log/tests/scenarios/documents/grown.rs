//! A log grown one operation at a time judges as the same log built at
//! once: every operation's validity, finality and intake, and every block of
//! the document.

use proptest::prelude::*;
use relationship_log::{Added, Document, Log, LogState};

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
                Added::Again => {}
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
