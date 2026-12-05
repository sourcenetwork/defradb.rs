use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, defra-node, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Refused create cleanup",
        name: "ReservationsAgree / ReplacementSafe / UnownedRowIntact / OrphansDropped / AcceptedRowIntact / EventuallyReleased",
        axis: Tla,
        anchor: "crates/engine/acp/src/external/registration.rs ExternalDocumentAcp::note_failure, ExternalDocumentAcp::refused_create_landed; crates/engine/acp/src/pending.rs PendingRegistration::needs_create_cleanup; crates/database/db/src/access/refused_create.rs DB::purge_refused_create, purge_refused_creates, purge_refused_pass",
        model_ref: "MC_RefusedCreateCleanup_{Green,RedSplit,RedReplay,RedOwner,RedReplica,RedRestored,RedOrphans,RedAccepted}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/pending.rs cleanup_requires_a_final_refusal_of_the_local_create; crates/engine/acp/src/external/registration.rs a_refused_create_the_provider_holds_for_its_creator_landed; tools/integration-test/tests/vera/create_gate/refused_cleanup.rs a_final_refusal_releases_the_doc_id_and_unique_value",
    },
    Property {
        family: "Refused create cleanup",
        name: "release_own / release_twice / release_other / drop_when_row_gone / drop_with_own_row / keep_for_replacement / cleanup_keeps_a_landed_create / cleanup_leaves_no_orphans / cleanup_releases_the_refused_create",
        axis: Lean,
        anchor: "crates/database/db/src/access/refused_create.rs DB::purge_refused_create, purge_refused_pass; crates/engine/acp/src/external/registration.rs ExternalDocumentAcp::refused_create_landed",
        model_ref: "RefusedCreateCleanup.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
