use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, acp, vera, http, cli, ffi, defra-node";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Add DAC policy",
        name: "INV_NoPolicyWithoutPermission / INV_NoPolicyWithoutCreator / INV_NoInvalidPolicy / INV_NoPolicyWithoutAcp / INV_ReturnedIsKeptLocally / INV_NoSilentFailure / INV_GoOrder / INV_SeedHonoured / INV_AuthorPreserved / INV_RivalAuthorWins / INV_CopyKept",
        axis: Tla,
        anchor: "crates/database/db/src/access/dac/mod.rs DB::add_dac_policy_as, DB::add_dac_policy_with_counter_as, DB::add_dac_policy_with_nonce_as, DB::add_policy, parse, build; crates/database/db/src/access/dac/policies.rs DacPolicies::keep, DacPolicies::get, DacPolicies::record_author, DacPolicies::adopt_held_body; crates/engine/acp/src/policy_lookup.rs RemotePolicies::add_policy; crates/engine/acp/src/zanzibar/store/persistent.rs PersistentZanzibarStore::store_policy",
        model_ref: "MC_DacPolicyAdd_{Green,Red_*}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Add DAC policy",
        name: "DacPolicyAuthor.record_keeps_held_author / record_legacy_stays_authorless / record_new_takes_creator / already_held_adopts_body / conflict_adopts_winner / loser_keeps_winners_author / re_register_preserves_author / winner_author_survives_conflict / fresh_store_keeps_proposed_author",
        axis: Lean,
        anchor: "crates/database/db/src/access/dac/policies.rs DacPolicies::record_author, DacPolicies::keep, DacPolicies::adopt_held_body; crates/engine/acp/src/zanzibar/store/persistent.rs PersistentZanzibarStore::store_policy",
        model_ref: "DacPolicyAuthor (lake build)",
        tiers: &[Contract],
        bound_by: "crates/database/db/src/access/dac/policies.rs a_write_that_lost_the_race_stores_the_held_body, a_write_that_lost_its_commit_stores_the_held_body; crates/database/db/tests/access/dac_policy.rs re_adding_a_policy_keeps_the_body_the_node_already_holds, a_policy_stored_without_an_author_re_adds_unchanged, a_fetched_copy_keeps_the_author_the_node_recorded",
    },
];
