use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "p2p";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Durable pending DAG bytes",
        name: "INV_Charged / INV_Admission: the receiver charges retained evidence, shares both admission bounds across registrations and rejects oversized identifiers",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/pending_store/store.rs register, quarantine, drop_evidence, sweep; crates/database/p2p/src/sync/pending_store/bytes.rs ByteChanges::publish; crates/database/p2p/src/message/pushlog.rs bounded_identifier",
        model_ref: "MC_PendingDagBytes_{Green,Red_Peer,Red_Total,Red_NoCredit,Red_Release,Red_Width}.cfg",
        tiers: &[Contract],
        bound_by: "crates/database/p2p/src/sync/pending_store/tests/bytes.rs concurrent_sources_cannot_spend_the_same_remaining_bytes, retained_evidence_and_a_repush_both_count_until_removed; crates/database/p2p/src/sync/manager/process/gossip_deferral_tests.rs push_and_provider_updates_share_the_deferral_budget; crates/database/p2p/src/message/pushlog.rs push_identifiers_are_bounded_in_each_encoding; tools/integration-test/tests/testo/net/gossip_admission.rs a_gossip_head_past_the_deferral_budget_is_reported",
    },
    Property {
        family: "Durable pending DAG bytes",
        name: "A replacement releases only the old bytes, retained evidence reduces headroom until removed, and each identifier is bounded",
        axis: Lean,
        anchor: "crates/database/p2p/src/sync/pending_store/bytes.rs ByteChanges::publish; crates/database/p2p/src/message/pushlog.rs bounded_identifier",
        model_ref: "PendingDagBytes.lean; replace_exact, retained_counts, expire_exact, shared_limits, bounded_fields",
        tiers: &[Contract],
        bound_by: "crates/database/p2p/src/sync/pending_store/tests/bytes.rs a_replacement_spends_only_the_difference, an_upgrade_that_does_not_fit_still_restores_the_original, retained_evidence_and_a_repush_both_count_until_removed; crates/database/p2p/src/message/pushlog.rs push_identifiers_are_bounded_in_each_encoding",
    },
];
