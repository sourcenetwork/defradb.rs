use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "pg-compat";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Postgres wire connection loop",
        name: "body_fits: the signed length covers both its header and all required fields",
        axis: Lean,
        anchor: "crates/database/pg-compat/src/wire/connection.rs check_frame_length",
        model_ref: "PgFrameLength.body_fits",
        tiers: &[Contract],
        bound_by: "crates/database/pg-compat/src/wire/connection.rs typed_lengths_include_their_own_header",
    },
    Property {
        family: "Postgres wire connection loop",
        name: "INV_Length: only the declared message length can admit a typed header",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/wire/connection.rs check_frame_length, Connection::next; crates/database/pg-compat/src/wire/process.rs run",
        model_ref: "MC_PgFrameLength_{Green,Red_HeaderOnly,Red_Buffered}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/pg_compat/frames.rs frontend_lengths_cover_the_required_fields",
    },
    Property {
        // One task serves a pg-compat connection: one deadline read at the
        // accept bounds the peek, the SSL and GSS refusals and the startup;
        // an extended-protocol error skips to the Sync; a fatal error or a
        // cancel request closes it and the loop returns. A copy's CopyDone
        // leaves the copy, so an Execute copy's Sync reaches on_sync. TLS
        // negotiation accepts direct and SSLRequest upgrades and refuses
        // plaintext startup when TLS is required.
        family: "Postgres wire connection loop",
        name: "INV_StartupWithinDeadline / INV_StartedNeverTimedOut / INV_NoQueryBeforeStartup / INV_TlsRequired / INV_SkipUntilSync / INV_SyncResumes / INV_CopyEnds / INV_NothingAfterEnd / LIVE_Ends: no connection outlives the startup deadline unstarted, a required-TLS endpoint never starts a plaintext session, nothing but Sync is handled during a skip, nothing is read after the end",
        axis: Tla,
        anchor: "crates/database/pg-compat/src/wire/process.rs serve, serve_with_tls, negotiate_tls, run, dispatch, report; crates/database/pg-compat/src/wire/connection.rs Connection::new, Connection::tls, Connection::into_plain, Connection::next, Connection::is_closed, Connection::poll_close; crates/database/pg-compat/src/handler/auth.rs DIDAuthHandler::on_startup",
        model_ref: "MC_PgWire_{Green_Startup,Green_Protocol,Green_Tls,Red_PeekNoDeadline,Red_SslNoDeadline,Red_StartupNoDeadline,Red_FreshDeadline,Red_DeadlineAfterStartup,Red_NoAwaitingSync,Red_HandleWhileSkipping,Red_SyncKeepsSkipping,Red_CopyFlagFromMessage,Red_CopyDoneStays,Red_ExtendedCopyDoneStays,Red_LoopAfterClose,Red_LoopAfterCloseRuns,Red_LoopAfterCloseHangs,Red_FatalStaysOpen,Red_StartupErrorNotFatal,Red_TlsRequired}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/database/pg-compat/tests/wire.rs ssl_is_refused_then_queries_run_and_a_fatal_error_closes_the_connection, a_client_that_starts_tls_directly_is_closed, a_tls_session_reports_secure_and_serves_queries, a_direct_tls_session_serves_queries, the_real_pg_server_with_tls_serves_an_upgraded_and_a_direct_session, require_tls_refuses_a_plaintext_startup, require_tls_refuses_a_plaintext_cancel_request, bytes_pipelined_after_an_ssl_request_fail_the_upgrade_at_once, a_client_that_sends_nothing_is_closed_at_the_startup_deadline; tools/integration-test/tests/testo/pg_compat/tls.rs pg_wire_tls_negotiates_hybrid_and_requires_tls",
    },
];
