use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query";

const SCENARIO: &str = "tools/integration-test/tests/testo/query/one_to_many/with_cid_doc_id.rs query_one_to_many_with_child_update_and_first_cid_and_doc_id";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Historical relation reads",
        name: "NoFuture / UniqueVersion",
        axis: Tla,
        anchor: "crates/database/db/src/read/related_history.rs record/position/versions_through",
        model_ref:
            "MC_HistoricalRelation_Green.cfg / MC_HistoricalRelation_Red_{Latest,Repeat}.cfg",
        tiers: &[Behavioral],
        bound_by: SCENARIO,
    },
    Property {
        family: "Historical relation reads",
        name: "lateVersionInvisible",
        axis: Lean,
        anchor: "crates/database/db/src/read/related_history.rs versions_through",
        model_ref: "HistoricalRelation (lake build)",
        tiers: &[Contract],
        bound_by: SCENARIO,
    },
];
