use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query, schema, integration-test";

const ANCHOR: &str = "crates/database/db/src/collection/mod.rs query_schema_of; crates/engine/query/src/planner/vector_routing.rs scoring_metric";
const TEST: &str = "tools/integration-test/tests/testo/index/owed_reindex.rs a_rebuild_keeps_the_vector_metric_without_searching_the_index";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vector reindex metric",
        name: "INV_Route / INV_Score: rebuilding suppresses index access without changing the metric or overriding the request",
        axis: Tla,
        anchor: ANCHOR,
        model_ref: "MC_VectorReindexMetric_Green.cfg / MC_VectorReindexMetric_Red_{Forget,Route,Override}.cfg",
        tiers: &[Behavioral],
        bound_by: TEST,
    },
    Property {
        family: "Vector reindex metric",
        name: "stable / no_route: the first matching field metric stays available even when no index can supply candidates",
        axis: Lean,
        anchor: ANCHOR,
        model_ref: "VectorReindexMetric.stable / no_route",
        tiers: &[Behavioral],
        bound_by: TEST,
    },
];
