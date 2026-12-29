use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat, db";

const RULE_TESTS: &str = "tools/integration-test/tests/testo/pg_compat/table_rules.rs a_duplicate_key_is_refused_by_every_write, a_multi_row_insert_with_a_duplicate_stores_nothing, repeated_nulls_are_accepted_by_a_unique_column, a_null_or_missing_required_value_is_refused";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres table rules",
        name: "INV_Required / INV_Unique / INV_Justified / INV_Atomic",
        axis: Tla,
        anchor: "crates/database/db/src/collection/validation.rs validate_document",
        model_ref: "MC_PgTableRules_{Green,Red_SkipRequired,Red_SkipUnique,Red_NullsEqual,Red_Partial}.cfg",
        tiers: &[Behavioral],
        bound_by: RULE_TESTS,
    },
    Property {
        family: "Postgres table rules",
        name: "admit_keeps_sound / admitAll_keeps_sound / admitAll_stores_every_row / null_collides_with_nothing",
        axis: Lean,
        anchor: "crates/database/db/src/index/manager/unique.rs save_healing_stale_unique",
        model_ref: "PgTableRules (lake build)",
        tiers: &[Behavioral],
        bound_by: RULE_TESTS,
    },
];
