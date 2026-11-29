use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "acp, db, defra-node, cli";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Refused create cleanup",
        name: "ReservationsAgree / ReplacementSafe / UnownedRowIntact / EventuallyReleased",
        axis: Tla,
        anchor: "crates/engine/acp/src/external/registration.rs ExternalDocumentAcp::note_failure; crates/engine/acp/src/pending.rs PendingRegistration::needs_create_cleanup; crates/database/db/src/access/refused_create.rs DB::purge_refused_create, purge_refused_creates",
        model_ref: "MC_RefusedCreateCleanup_{Green,RedSplit,RedReplay,RedOwner,RedReplica,RedRestored}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/engine/acp/src/pending.rs cleanup_requires_a_final_refusal_of_the_local_create; tools/integration-test/tests/vera/create_gate/refused_cleanup.rs a_final_refusal_releases_the_doc_id_and_unique_value",
    },
    Property {
        family: "Refused create cleanup",
        name: "release_own / release_twice / release_other",
        axis: Lean,
        anchor: "crates/database/db/src/access/refused_create.rs DB::purge_refused_create",
        model_ref: "RefusedCreateCleanup.lean",
        tiers: &[Boundary],
        bound_by: "",
    },
];
