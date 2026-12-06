use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Variable positions",
        name: "reflexive / scalar_not_list / nullable_element_not_required / default_fills_required / no_default_stays_nullable: declared input types respect list and nullability wrappers and Go's defaults",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/variable_positions.rs compatible, Walk::value; crates/engine/query/src/query_parse/variable_positions_disabled.rs compatible, Walk::value",
        model_ref: "VariablePosition (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Variable positions",
        name: "NoMistypedExecution: an incompatible declaration is rejected before execution",
        axis: Tla,
        anchor: "crates/engine/query/src/runner/executor.rs run_prepared; prepare.rs prepare_mutations; turn.rs run_turn_with_delegation",
        model_ref: "MC_VariablePosition_{Green,Red,Red_Prepare,Red_Turn}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
