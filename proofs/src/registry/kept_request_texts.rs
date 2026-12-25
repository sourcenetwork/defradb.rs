use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Kept request texts",
        name: "INV_SameAsFresh: a request answered from a kept parsed text gets what it would get by reading the text itself, whatever schema the text was checked against before and whichever variables other requests left out",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/mod.rs QueryRunner::checked_operation; crates/engine/query/src/runner/parsed_texts.rs ParsedTexts::parse, ParsedText::checked_against, ParsedText::passed; crates/engine/query/src/query_parse/variables.rs omit_unset_variables",
        model_ref: "MC_ParsedText_{Green,Red_AnySchema,Red_SharedCopy}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/query/src/runner/parsed_texts_tests.rs a_kept_text_is_checked_again_when_the_schema_changes, a_request_without_a_variable_leaves_it_in_the_kept_text",
    },
];
