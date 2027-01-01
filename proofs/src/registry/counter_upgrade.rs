use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "db";
const PLAN: &str = "crates/database/db/src/definition/migration/counters.rs parse, plan_move, settle; crates/database/db/src/definition/migration/shortid.rs move_crdt_keys";
const CASE: &str = "crates/database/db/tests/definition/counter_migration.rs a_legacy_counter_follows_its_document_through_both_upgrades, accumulators_move_into_their_documents_once, a_local_counter_must_match_both_collection_and_version";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Counter ownership across ID upgrades",
        name: "Counter ownership across ID upgrades",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "CounterUpgrade.framing / roundtrip / reopened",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
    Property {
        family: "Counter ownership across ID upgrades",
        name: "INV_Total",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_CounterUpgrade_{Green,Red_Slash,Red_Text,Red_Lookup,Red_Public,Red_Root,Red_Reverse,Red_Version,Red_Metadata,Red_Max,Red_Keep,Red_Drop,Red_Leave,Red_Twice,Red_Stall,Red_Skip}.cfg",
        tiers: &[Tier::Behavioral],
        bound_by: CASE,
    },
];
