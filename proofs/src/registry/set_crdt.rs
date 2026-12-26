use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "crdt, db-merge";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The set CRDT keeps one add/remove winner per element. Concurrent
        // operations on different elements both land; a same-element race is
        // decided by priority, then an add over a remove, then operation ID; a
        // remove is a tombstone so a
        // later add can restore the element; a full replacement is one
        // operation that adds every element it names, present ones too, so it
        // wins against an older concurrent remove. The crdt tests check the contract
        // and add/remove/readd, and the testo test drives the same behaviour
        // through GraphQL.
        family: "Set CRDT per-element merge",
        name: "INV_Converge / INV_PerElement / INV_DisjointKept / INV_RemovalWins / INV_AddWins / INV_ReplaceReadsTarget / INV_ReplaceNamedWins: an LWW-element set converges under reordered delivery, changes only named elements, keeps removals as winning tombstones, never lets a remove beat an add of the same element at the same priority, and a full replacement reads back as the set it names and loses a named element only to a later remove",
        axis: Tla,
        anchor: "crates/building-blocks/crdt/src/field/set.rs SetField::operation, SetField::write_data, SetField::effect, SetField::merge, SetField::materialize; crates/building-blocks/crdt/src/field/tagged.rs local_write, land, fold_history; crates/database/db/src/merge/merge_handler/field_tagged.rs merge_field_tagged; crates/database/db/src/write/autocommit/helpers.rs prepare_tagged_writes; crates/building-blocks/crdt/tests/integration/field_contract.rs sets_meet_the_contract, set_add_remove_and_readd_follow_their_own_operations, a_replacement_wins_against_an_older_remove_of_an_element_it_keeps; tools/integration-test/tests/testo/mutation/update/crdt/set.rs set_add_remove_replace_and_readd; tools/integration-test/tests/testo/net/simple/replicator/crdt/set.rs a_replacement_wins_against_an_older_remove_of_an_element_it_keeps",
        model_ref: "MC_SetCrdt_{Green,Red_LateWins,Red_NoTieBreak,Red_NoKindRank,Red_NoTombstone,Red_RemoveWholeSet,Red_ReplaceAddsOnly,Red_ReplaceSkipsPresent}.cfg",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/integration/field_contract.rs set_add_remove_and_readd_follow_their_own_operations, a_replacement_wins_against_an_older_remove_of_an_element_it_keeps; tools/integration-test/tests/testo/mutation/update/crdt/set.rs set_add_remove_replace_and_readd, set_create_and_replace_sort_and_deduplicate; tools/integration-test/tests/testo/net/simple/replicator/crdt/set.rs concurrent_adds_of_different_elements_both_remain, a_concurrent_add_and_remove_of_one_element_converge, a_replacement_wins_against_an_older_remove_of_an_element_it_keeps",
    },
    Property {
        // The per-element winner is a join: priority first, then an add over a
        // remove, then operation ID. Joining is commutative, associative and
        // idempotent, and applying one
        // element's operation leaves every other element alone. A stored field
        // also keeps its highest merged priority, so the Lean model proves that
        // priority merges commutatively even when no element winner changes. A
        // full replacement's changes, derived from the writer's visible set, are
        // modelled only in SetCrdt.tla.
        family: "Set CRDT per-element merge",
        name: "pick_comm / pick_assoc / pick_idem / join_comm / join_assoc / join_idem / apply_other / mergeStored_comm / mergeStored_assoc / mergeStored_idem: per-element winner joins are order-free under the priority, kind and ID order, a stored field's priority merge is order-free even with no winner change, and a one-element update is local",
        axis: Lean,
        anchor: "crates/building-blocks/crdt/src/field/set.rs SetField::merge, SetField::effect; crates/building-blocks/crdt/tests/integration/field_contract.rs a_set_merge_priority_is_commutative_when_no_winner_changes",
        model_ref: "SetCrdt (lake build)",
        tiers: &[Contract],
        bound_by: "crates/building-blocks/crdt/tests/integration/field_contract.rs sets_meet_the_contract, set_add_remove_and_readd_follow_their_own_operations",
    },
];
