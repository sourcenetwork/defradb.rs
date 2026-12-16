use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "vera, vera-embedded";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vera 0.3 integration",
        name: "INV_HealthyRead / INV_NoStaleAnswer / INV_NoEmptyBlock",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host.rs placed; crates/engine/vera/src/vera_rs/provider.rs query_policy_current; crates/engine/vera/src/vera_rs/provider/verified.rs WallPace::fresh",
        model_ref: "MC_IdleHomeRefresh_{Green,Red_Heartbeat,Red_OutsideVerified,Red_NoLocalRefresh,Red_StaleAnswer}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/vera03.rs an_idle_local_home_refreshes_a_current_policy_read; crates/engine/vera-embedded/tests/hosted_node.rs idle_local_home_refreshes_without_finalizing_a_block, idle_backup_refreshes_a_verified_read_through_the_holder",
    },
    Property {
        family: "Vera 0.3 integration",
        name: "INV_TrustMatchesNode / INV_UnknownRefused",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_from; crates/engine/vera-embedded/src/host/switch.rs Settling::settle; crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again; crates/engine/vera-embedded/src/host/voter.rs HostedNode::home_trust",
        model_ref: "MC_HomeTermPublication_{Green,Red_Switch,Red_Cancel,Red_Restart,Red_UnknownTrust}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/vera03.rs a_home_publishes_the_term_its_takeover_accepted; crates/engine/vera-embedded/src/host/restart_tests.rs a_restart_publishes_the_reopened_nodes_terms; crates/engine/vera-embedded/src/host/switch/tests.rs a_cancelled_switch_publishes_the_running_nodes_terms; crates/engine/vera-embedded/src/host/finality.rs unreadable_terms_refuse_trust_until_a_verified_refresh",
    },
    Property {
        family: "Vera 0.3 integration",
        name: "hybrid_preserves_pending / own_hybrid_is_pending / publication_never_regresses / accepted_is_published / refresh_keeps_height / unknown_terms_refused",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/provider/create_policy.rs pending_policy_create; crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_terms, HomeFinality::with_schedule; crates/engine/vera/src/vera_rs/provider/verified.rs WallPace::fresh",
        model_ref: "Vera03Integration (lake build)",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/vera03.rs a_journaled_hybrid_policy_create_is_reported_as_pending, a_home_publishes_the_term_its_takeover_accepted, an_idle_local_home_refreshes_a_current_policy_read; crates/engine/vera/src/vera_rs/provider/signer_tests.rs a_pending_hybrid_create_is_reported_for_its_policy",
    },
];
