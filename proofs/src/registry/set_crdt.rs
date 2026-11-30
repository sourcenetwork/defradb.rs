use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "crdt, db-merge";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The set CRDT keeps one add/remove winner per element. Concurrent
        // operations on different elements both land; a same-element race is
        // decided by priority, then operation ID; a remove is a tombstone so a
        // later add can restore the element. The crdt tests check the contract
        // and add/remove/readd, and the testo test drives the same behaviour
        // through GraphQL.
        family: "Set CRDT per-element merge",
        name: "INV_Converge / INV_PerElement / INV_DisjointKept / INV_RemovalWins: an LWW-element set converges under reordered delivery, changes only named elements, and keeps removals as winning tombstones",
        axis: Tla,
        anchor: "crates/building-blocks/crdt/src/field/set.rs SetField::write_data, SetField::effect, SetField::merge, SetField::materialize; crates/building-blocks/crdt/src/field/tagged.rs local_write, land, fold_history; crates/database/db/src/merge/merge_handler/field_tagged.rs merge_field_tagged; crates/database/db/src/write/autocommit/helpers.rs prepare_tagged_writes; crates/building-blocks/crdt/tests/field_contract.rs sets_meet_the_contract, set_add_remove_and_readd_follow_their_own_operations; tools/integration-test/tests/testo/mutation/update/crdt/set.rs set_add_remove_replace_and_readd",
        model_ref: "MC_SetCrdt_{Green,Red_LateWins,Red_NoTieBreak,Red_NoTombstone,Red_RemoveWholeSet}.cfg",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/field_contract.rs set_add_remove_and_readd_follow_their_own_operations; tools/integration-test/tests/testo/mutation/update/crdt/set.rs set_add_remove_replace_and_readd",
    },
    Property {
        // The per-element winner is a join: priority first, then operation ID.
        // Joining is commutative, associative and idempotent, and applying one
        // element's operation leaves every other element alone.
        family: "Set CRDT per-element merge",
        name: "pick_comm / pick_assoc / pick_idem / join_comm / join_assoc / join_idem / apply_other: per-element winner joins are order-free and a one-element update is local",
        axis: Lean,
        anchor: "crates/building-blocks/crdt/src/field/set.rs SetField::merge, SetField::effect",
        model_ref: "SetCrdt (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/field_contract.rs sets_meet_the_contract, set_add_remove_and_readd_follow_their_own_operations",
    },
];
