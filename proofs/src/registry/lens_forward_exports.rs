use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "lens, db";
const ANCHOR: &str = "crates/foundation/lens/src/wasm.rs compile_modules, validate_forward_exports, add, add_with_id; crates/database/db/src/definition/migration/committed_lenses.rs CommittedLensStore::add_with_id, DB::register_committed_lens, CommittedLensStore::owe";
const CASES: &str = "crates/foundation/lens/src/wasm/tests.rs registration_checks_the_selected_forward_exports; crates/database/db/tests/definition/committed_lenses.rs a_refused_migration_does_not_create_or_clear_an_owed_lens";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "LensForwardExports",
        name: "forward / inverted / pipeline / rejected",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "LensForwardExports.forward / LensForwardExports.inverted / LensForwardExports.pipeline / LensForwardExports.rejected",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "LensForwardExports",
        name: "INV_Exports",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_LensForwardExports_{Green,Red_Missing,Red_Kind,Red_Signature,Red_Memory,Red_Direction,Red_Extra,Red_Named,Red_Partial,Red_Owe,Red_Lost}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
