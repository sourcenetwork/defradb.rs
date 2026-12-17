use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "vera, vera-embedded";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Vera 0.3 integration",
        name: "INV_Receipt / INV_Bound",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/switch.rs HostedNode::switch, Settling::settle",
        model_ref: "MC_CommittedSwitch_{Green,Red_Receipt,Red_Bound}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/engine/vera-embedded/src/host/switch/tests.rs a_committed_switch_survives_unreadable_terms",
    },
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
        name: "INV_TrustMatchesNode / INV_UnknownRefused / INV_ClosedLinkStaysClosed",
        axis: Tla,
        anchor: "crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_from, HostedNode::refresh_terms; crates/engine/vera-embedded/src/host/switch.rs Settling::settle; crates/engine/vera-embedded/src/host/restart.rs HostedNode::start_again; crates/engine/vera-embedded/src/link.rs Link::open, Link::close; crates/engine/vera-embedded/src/host/voter.rs HostedNode::home_trust",
        model_ref: "MC_HomeTermPublication_{Green,Red_Switch,Red_Cancel,Red_Restart,Red_UnknownTrust,Red_LinkReopens,Red_RecoverReopens}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/vera03.rs a_home_publishes_the_term_its_takeover_accepted; crates/engine/vera-embedded/src/host/restart_tests.rs a_restart_publishes_the_reopened_nodes_terms; crates/engine/vera-embedded/src/host/switch/tests.rs a_cancelled_switch_publishes_the_running_nodes_terms; crates/engine/vera-embedded/src/host/finality.rs unreadable_terms_refuse_trust_until_a_verified_refresh, a_terms_refresh_failure_closes_the_link_and_a_closed_link_stays_closed",
    },
    Property {
        family: "Vera 0.3 integration",
        name: "INV_HealthyStarts / INV_FailsOnlyAtDeadline",
        axis: Tla,
        anchor: "crates/engine/vera/src/vera_rs/provider/verified.rs initial_state, initial_state_with, Startup, STARTUP_PAUSE_CAP; crates/engine/vera/src/vera_rs/provider.rs VeraRsProvider::connect; crates/building-blocks/inputs/src/retry.rs Jitter::pause",
        model_ref: "MC_StartupState_{Green,Red_NoRetry,Red_Uncapped}.cfg",
        tiers: &[Behavioral],
        bound_by: "crates/engine/vera/src/vera_rs/provider/verified/tests.rs missed_startup_challenges_back_off_and_the_local_witness_ends_the_race, a_stream_header_ends_the_startup_race_while_the_witness_waits, a_non_followed_startup_waits_for_the_stream_alone",
    },
    Property {
        family: "Vera 0.3 integration",
        name: "hybrid_preserves_pending / own_hybrid_is_pending / publication_never_regresses / accepted_is_published / refresh_keeps_height / unknown_terms_refused / committed_survives_unreadable",
        axis: Lean,
        anchor: "crates/engine/vera/src/vera_rs/provider/create_policy.rs pending_policy_create; crates/engine/vera-embedded/src/host/finality.rs HomeFinality::refresh_terms, HomeFinality::with_schedule; crates/engine/vera-embedded/src/host/switch.rs HostedNode::switch; crates/engine/vera/src/vera_rs/provider/verified.rs WallPace::fresh",
        model_ref: "Vera03Integration (lake build)",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/acp/dac/vera03.rs a_journaled_hybrid_policy_create_is_reported_as_pending, a_home_publishes_the_term_its_takeover_accepted, an_idle_local_home_refreshes_a_current_policy_read; crates/engine/vera/src/vera_rs/provider/signer_tests.rs a_pending_hybrid_create_is_reported_for_its_policy; crates/engine/vera-embedded/src/host/switch/tests.rs a_committed_switch_survives_unreadable_terms",
    },
];
