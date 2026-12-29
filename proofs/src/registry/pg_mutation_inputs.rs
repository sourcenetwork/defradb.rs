use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "pg-compat";

const WITNESSES: &str = concat!(
    "crates/database/pg-compat/src/bridge/tests.rs mutations_require_one_input; ",
    "tools/integration-test/tests/testo/pg_compat/mutation_inputs.rs refused_mutations_leave_the_target_unchanged",
);

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres mutation inputs",
        name: "INV_Input / INV_Result",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/bridge/mod.rs parse_statement",
        model_ref: "PgMutationInputs.tla; MC_PgMutationInputs_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: WITNESSES,
    },
    Property {
        family: "Postgres mutation inputs",
        name: "single_input / extra_input_refused",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/bridge/dml.rs validate_mutation_inputs",
        model_ref: "PgMutationInputs (lake build)",
        tiers: &[Boundary],
        bound_by: WITNESSES,
    },
];
