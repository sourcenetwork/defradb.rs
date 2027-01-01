use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, integration-test";
const PLAN: &str = "crates/engine/query/src/plan/mutation/upsert.rs UpsertNode::upsert_by_id; crates/engine/query/src/runner/mutation.rs QueryRunner::execute_single_mutation";
const CASE: &str = "tools/integration-test/tests/testo/mutation/save_migrated.rs a_named_save_keeps_an_omitted_lens_value, a_committed_named_save_keeps_an_omitted_lens_value, a_supplied_false_wins_over_the_lens, a_committed_false_wins_over_the_lens, discarding_a_named_save_keeps_the_original_document";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Named saves patch the migrated document",
        name: "Named saves patch the migrated document",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "MigratedNamedSave.omitted / overrideValue / discard",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Named saves patch the migrated document",
        name: "INV_Save",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_MigratedNamedSave_{Green,Red_auto,Red_commit,Red_discard,Red_New,Red_Default,Red_Leak}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
