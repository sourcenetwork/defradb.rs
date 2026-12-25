use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "lens";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Lens arithmetic NaN",
        name: "INV_Canonical / INV_Compiled",
        axis: Tla,
        anchor: "crates/foundation/lens/src/engine/shared.rs base_config, LensEngine::new",
        model_ref: "MC_LensNan_{Green,Red_Disabled,Red_Bypass}.cfg",
        tiers: &[Behavioral, Boundary],
        bound_by: "tools/integration-test/tests/testo/collection_version/nan_canonical.rs arithmetic_nan_bits_are_canonical_through_a_registered_lens, arithmetic_nan_bits_are_canonical_through_an_inverse_migration; crates/foundation/lens/src/engine/shared.rs arithmetic_nan_payloads_are_canonicalized",
    },
    Property {
        family: "Lens arithmetic NaN",
        name: "machine_independent / idempotent / fields / binary64_bits / binary32_bits",
        axis: Lean,
        anchor: "crates/foundation/lens/src/engine/shared.rs base_config",
        model_ref: "LensNan (lake build); compiler correctness is Wasmtime's external boundary, exercised by arithmetic_nan_payloads_are_canonicalized and arithmetic_nan_bits_are_canonical_through_a_registered_lens",
        tiers: &[Boundary],
        bound_by: "",
    },
];
