use super::{Axis, Property, Tier};

pub(super) const CRATES: &str = "defra-node, storage, integration-test";
const PLAN: &str = "crates/entry-points/defra-node/src/node_builder.rs NodeBuilder::open_store; crates/engine/storage/src/backends/regolith/store.rs RegolithStore::open_with_options; crates/engine/storage/src/backends/regolith/rewrite/protocol.rs Names::recover";
const CASE: &str = "tools/integration-test/tests/testo/node/rewrite_recovery.rs a_missing_root_restores_the_original_store_before_cleanup, a_lone_rewrite_is_refused_and_preserved";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Node startup preserves missing store roots for rewrite recovery",
        name: "Node startup preserves missing store roots for rewrite recovery",
        axis: Axis::Lean,
        anchor: PLAN,
        model_ref: "MissingStoreRoot.original / untrusted / empty",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
    Property {
        family: "Node startup preserves missing store roots for rewrite recovery",
        name: "INV_Recovery",
        axis: Axis::Tla,
        anchor: PLAN,
        model_ref: "MC_MissingStoreRoot_{Green,Red_Create,Red_Skip,Red_Trust,Red_Fresh,Red_Discard,Red_Keep}.cfg",
        tiers: &[Tier::Contract],
        bound_by: CASE,
    },
];
