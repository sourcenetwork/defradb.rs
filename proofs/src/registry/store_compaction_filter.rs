use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "storage";
const PLAN: &str = "crates/engine/storage/src/backends/regolith/config.rs RegolithStoreOptions::validate_open; crates/engine/storage/src/backends/regolith/store.rs RegolithStore::open_with_options; crates/engine/storage/src/backends/regolith/transaction.rs RegolithTxn::open_read_only";
const CASE: &str = "crates/engine/storage/tests/integration/compaction_filter.rs a_filter_is_refused_before_any_store_is_created, neither_open_mode_runs_a_filter_on_an_existing_store, supported_options_keep_values_visible_through_compaction; crates/engine/storage/src/backends/regolith/config.rs an_open_keeps_the_configured_key_limit";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Store opens reject caller compaction filters",
        name: "Store opens reject caller compaction filters",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "StoreCompactionFilter.refuse / retain / accepted",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Store opens reject caller compaction filters",
        name: "INV_Open",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_StoreCompactionFilter_{Green,Red_Memory,Red_Disk,Red_ReadOnly,Red_Recover,Red_Late,Red_Reject,Red_Default,Red_Drop,Red_Snapshot,Red_Range}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
