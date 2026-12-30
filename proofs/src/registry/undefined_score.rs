use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-core";
const ANCHOR: &str =
    "crates/foundation/defra-core/src/vector/metric.rs Metric::similarity / ordered";
const CASES: &str = "crates/foundation/defra-core/tests/integration/vector_metric.rs undefined_scores_rank_behind_every_finite_score";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector similarity ordering",
        name: "last / unchanged / ordered",
        axis: Axis::Lean,
        anchor: ANCHOR,
        model_ref: "UndefinedScore.last / UndefinedScore.unchanged / UndefinedScore.ordered",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
    Property {
        family: "Vector similarity ordering",
        name: "INV_Score",
        axis: Axis::Tla,
        anchor: ANCHOR,
        model_ref: "MC_UndefinedScore_{Green,Red_Dot,Red_Euclidean,Red_Sign}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASES,
    },
];
