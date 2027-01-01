use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "defra-core";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector normalization",
        name: "ScaledWhenAdmitted: accepted cosine vectors cannot skip scaling",
        axis: Tla,
        anchor: "crates/foundation/defra-core/src/vector/metric.rs prepare",
        model_ref: "VectorNormalizationGreen.cfg / VectorNormalizationRed.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/query/simple/with_similarity_flat_index_limits.rs a_flat_cosine_page_scales_before_narrowing",
    },
    Property {
        family: "Vector normalization",
        name: "scale_before_pack: fused conversion preserves scaling order",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/vector/metric.rs prepare",
        model_ref: "VectorNormalization.scale_before_pack",
        tiers: &[Contract],
        bound_by: "crates/foundation/defra-core/tests/integration/vector_metric.rs cosine_scales_before_narrowing",
    },
];
