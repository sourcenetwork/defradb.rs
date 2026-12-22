use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str =
    "identity, http, defra-p2p-adapter, defra-pinc, pg-compat, ffi, query, defra-core";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // #3715, defra.auth, defra.auth.anonymous, defra.auth.accepted,
        // defra.auth.rejected.*, defra.auth.expiry: every surface that
        // checks a bearer token decides with the one `verify_bearer` (HTTP
        // through `authenticate`, Postgres-wire login on its password, P2P
        // on its bare token);
        // a request with no token acts as no one (no node or `--identity`
        // fallback), and is refused on P2P; an
        // accepted token names the surface's audience; a refusal names the
        // first failing check in order; a refused request writes nothing; a
        // request is never dispatched past its token's `exp`; FFI builds its
        // context with the same `request_context` as HTTP; a Postgres-wire
        // session runs no statement at or after its login token's `exp`: one
        // made then ends the session, and one admitted before it that waits
        // past it is refused at dispatch; a session closed for it runs
        // nothing more.
        family: "Request authentication",
        name: "INV_OneDecision / INV_SameAnswer / INV_AnonymousIsNoOne / INV_AudienceNamed / INV_AcceptIffAllPass / INV_NoDispatchExpired / INV_RefusedWritesNothing / INV_ReasonOrder / INV_SharedContext / INV_PgNoStatementAfterExp / INV_PgClosesAtExp / PROP_PgClosedRunsNothing / INV_VerifyOnlyIsHttpOnly: every surface authenticates a bearer token with one decision",
        axis: Tla,
        anchor: "crates/building-blocks/identity/src/auth/authenticate.rs bearer_of, authenticate; crates/building-blocks/identity/src/auth/verify.rs verify_bearer, verify_bearer_signing_key_only; crates/building-blocks/identity/src/auth/caller.rs request_context, Caller::context; crates/surfaces/http/src/auth_middleware.rs auth_middleware, authenticate_application; crates/surfaces/p2p-adapter/src/manage/auth.rs verify_actor_token, ensure_live; crates/database/pinc/src/transport.rs PincTransport::get_peer_identity; crates/database/pg-compat/src/handler/auth.rs DIDAuthHandler::on_startup, ensure_session_live, session_caller; crates/database/pg-compat/src/handler/execute.rs execute_sql; crates/entry-points/ffi/src/target.rs Caller::context; crates/engine/query/src/runner/turn.rs QueryRunner::drive; crates/foundation/defra-core/src/request_context.rs RequestContext::authorization_valid_now",
        model_ref: "MC_RequestAuth_{Green,Red_NodeFallback,Red_SkipAudience,Red_NoDispatchExpiry,Red_SurfaceCopyDiverges,Red_ReasonOrder,Red_RefusedRuns,Red_FfiOwnContext,Red_PgNoStatementCheck,Red_PgNoCarriedExp,Red_KeyGateEverywhere}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/identity/tests/integration/auth_tests.rs no_token_is_anonymous_and_another_scheme_is_invalid, each_failed_check_is_refused_with_gos_reason, an_authenticated_request_acts_as_its_caller_with_its_token; crates/surfaces/p2p-adapter/src/manage/auth.rs rejects_a_missing_token; crates/surfaces/p2p-adapter/src/manage/serve.rs a_token_expired_within_the_skew_dispatches_nothing; crates/database/pg-compat/tests/wire.rs a_session_ends_when_its_login_token_expires, a_statement_carries_its_session_expiry_to_dispatch; crates/engine/query/src/runner/mutation.rs anonymous_truncate_validates_once_as_no_one",
    },
    Property {
        // #3715, defra.auth.accepted, defra.auth.rejected.*,
        // defra.auth.anonymous, defra.auth.expiry: `verify_bearer` refuses
        // with the first failing check and accepts exactly when all pass,
        // as the token's DID until its `exp`; no token is anonymous on every
        // header surface whatever identity the node has, and refused on a
        // P2P surface; any audience list naming
        // the token's audience accepts it; FFI and HTTP contexts agree; a
        // Postgres-wire statement is admitted iff the session is anonymous
        // or before its token's `exp`, so a login accepted inside the skew
        // can be refused at its first statement.
        family: "Request authentication",
        name: "RequestAuth.verify_is_first_failing / reason_is_first_failing / accept_iff_all_pass / accepted_is_signer / accepted_context / one_decision / verify_only_refused_outside_http / verify_only_accepted_only_by_http / signing_key_only_agrees / absent_token_is_anonymous / handed_no_token_is_refused / any_listed_audience_accepts / ffi_and_http_contexts_agree / expired_never_dispatches / unreadable_expiry_does_not_bound_dispatch / statement_admitted_iff / statement_refusal_is_expired / login_stores_token_exp / pg_login_refuses_as_verify / pg_login_is_the_users / skew_login_refused_at_first_statement / skew_login_witness / anonymous_session_always_live / old_anonymous_acted_as_start_identity / late_signature_names_the_wrong_reason / missing_iat_is_invalid",
        axis: Lean,
        anchor: "crates/building-blocks/identity/src/auth/authenticate.rs bearer_of, authenticate, Authenticated, DelegationCheck; crates/building-blocks/identity/src/auth/verify.rs verify_bearer; crates/building-blocks/identity/src/auth/caller.rs request_context, unverified_expiry, Caller::context; crates/building-blocks/identity/src/auth/rejection.rs Rejection; crates/surfaces/p2p-adapter/src/manage/auth.rs verify_actor_token; crates/database/pinc/src/transport.rs PincTransport::get_peer_identity; crates/database/pg-compat/src/handler/auth.rs DIDAuthHandler::on_startup, ensure_session_live; crates/database/pg-compat/src/handler/execute.rs execute_sql; crates/foundation/defra-core/src/request_context.rs RequestContext::authorization_valid_at",
        model_ref: "RequestAuth (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/building-blocks/identity/tests/integration/auth_tests.rs a_valid_token_proves_its_signer_until_its_expiry, any_expected_audience_the_token_names_is_enough, each_failed_check_is_refused_with_gos_reason, a_forged_signature_is_an_invalid_token, a_token_without_iat_is_an_invalid_token, no_token_is_anonymous_and_another_scheme_is_invalid; crates/database/pg-compat/tests/wire.rs a_session_ends_when_its_login_token_expires, a_refused_login_says_why",
    },
];
