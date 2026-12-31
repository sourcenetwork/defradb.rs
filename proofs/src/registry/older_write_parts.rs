use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db, integration-test";
const PLAN: &str = "crates/database/db/src/collection/value.rs Collection::prepare_document_value, Collection::merge_local_document_value; crates/database/db/src/collection/index.rs Collection::update_with_indexes_parts";
const CASE: &str = "tools/integration-test/tests/testo/collection_version/older_write.rs a_name_edit_at_the_old_version_keeps_the_newer_email, a_pinned_batch_keeps_both_the_email_and_its_clear";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "An older partial write preserves undeclared document parts",
        name: "An older partial write preserves undeclared document parts",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "OlderWriteParts.carry / repeated / declared_wins / replacement",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "An older partial write preserves undeclared document parts",
        name: "INV_Parts",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_OlderWriteParts_{Green,Red_Drop,Red_Pin,Red_Rekey,Red_Reset,Red_Forget,Red_Reseed,Red_Invent,Red_Reload,Red_Operand,Red_Replace,Red_Override}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
