use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "http, query, cli (#3828)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // `GET /graphql` refuses, before anything runs, a document that could
        // run a mutation. So a GET writes nothing, and the bare 503 the
        // admission middleware gives a GET cut off by a stop, which the
        // client resends, never follows a write.
        family: "GraphQL GET read-only",
        name: "INV_GetWritesNothing / INV_BareMeansNothingWritten / INV_AbortedMeansNothingWritten / INV_QueriesAnswer: a GET writes no document, a bare 503 and an `aborted` refusal go only to a GET that wrote nothing, and a document the executor answers with reads alone is never refused",
        axis: Tla,
        anchor: "crates/surfaces/http/src/handlers/graphql/query.rs graphql_get, selects_mutation; crates/surfaces/http/src/error.rs HttpError::write_aborted; crates/engine/query/src/query_parse/parser.rs parse_document, parse_request_document; crates/surfaces/http/src/server.rs Server::router; crates/entry-points/cli/src/commands/client/http_client/mod.rs HttpClient::send_with_retries",
        model_ref: "MC_GraphqlGetReadOnly_{Green,Red_NoGuard,Red_NamedOnly,Red_AnyMutation,Red_OtherParser,Red_RefuseAfterRun}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/node/graphql_get.rs a_mutation_sent_as_a_get_is_refused_and_writes_nothing, a_mutation_selected_by_operation_name_in_a_get_is_refused_and_writes_nothing, a_query_sent_as_a_get_answers; crates/surfaces/http/tests/integration/request_admission.rs a_request_on_a_stopped_edge_is_answered_indeterminate",
    },
    Property {
        family: "GraphQL GET read-only",
        name: "check_is_the_executors_pick / a_get_never_writes / a_read_get_is_answered: the check counts exactly the mutations the executor's pick holds, so with one parser a GET it lets through runs no mutation and a GET answered with reads alone is let through",
        axis: Lean,
        anchor: "crates/surfaces/http/src/handlers/graphql/query.rs selects_mutation; crates/engine/query/src/query_parse/parser.rs parse_request_document",
        model_ref: "GraphqlGetReadOnly.lean",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/http/src/handlers/graphql/query.rs a_get_refuses_every_mutation_it_could_run",
    },
];
