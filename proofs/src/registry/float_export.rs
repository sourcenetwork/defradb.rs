use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "query, cli";
const ANCHOR: &str = "crates/engine/query/src/schema_gen/generator.rs scalar_to_gql_type / into_mutation_input / crates/entry-points/cli/src/commands/sdl.rs SdlGenerateArgs::execute";
const CASES: &str = "tools/integration-test/tests/testo/node/sdl_float_widths.rs generated_fields_and_mutation_inputs_preserve_float_widths";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Generated floating scalar names",
        name: "distinct / alias / element",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "FloatExport.distinct / FloatExport.alias / FloatExport.element",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Generated floating scalar names",
        name: "INV_Width",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_FloatExport_{Green,Red_Collapse,Red_Missing,Red_Twice,Red_Wrap}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
