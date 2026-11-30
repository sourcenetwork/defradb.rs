use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "db, query, defra-http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Client commit outcome",
        name: "NoRefusedEffect / AcknowledgedEffect",
        axis: Tla,
        anchor: "crates/engine/query/src/error.rs commit_outcome; crates/database/db/src/txn/registry/lifecycle.rs record_commit_outcome",
        model_ref: "MC_CommitOutcome_Green.cfg / MC_CommitOutcome_Red_*.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/txn/request.rs txn_request_with_commit_succeeds; tools/integration-test/tests/testo/txn/crash.rs a_commit_answered_success_survives_a_kill; tools/integration-test/tests/testo/txn/unique_isolation.rs the_losers_rerun_is_refused_with_the_unique_code; tools/integration-test/tests/testo/txn/commit_outcome.rs a_wal_sync_error_reports_unknown, an_autocommit_wal_sync_error_reports_unknown",
    },
    Property {
        family: "Client commit outcome",
        name: "commit_outcome_round_trip",
        axis: Lean,
        anchor: "crates/engine/query/src/error.rs CommitOutcome",
        model_ref: "CommitOutcome.lean",
        tiers: &[Contract],
        bound_by: "crates/surfaces/http/tests/unit/graphql_commit_receipt.rs commit_outcome_wire_values_match_model",
    },
];
