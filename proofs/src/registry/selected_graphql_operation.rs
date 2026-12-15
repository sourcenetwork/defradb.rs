use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, cli, integration-test";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Selected GraphQL operation",
        name: "a named mutation uses the actor's signer and is not replayed as a read",
        axis: Tla,
        anchor: "crates/engine/query/src/query_parse/parser.rs selected_operation_is_mutation; crates/entry-points/cli/src/commands/client/http_client/graphql.rs HttpClient::graphql; tools/integration-test/src/actions/query/request.rs Request::scope",
        model_ref: "MC_SelectedGraphqlOperation_{Green,Red_Retry,Red_Signing}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/tests/integration/http_client_tests.rs named_mutation_does_not_retry_after_lost_response, named_query_can_retry_even_after_a_mutation_definition; tools/integration-test/tests/testo/signature/caller_key.rs signature_in_process_graphql_update_signs_with_the_callers_key",
    },
    Property {
        family: "Selected GraphQL operation",
        name: "classification follows the selected operation rather than the lead token",
        axis: Lean,
        anchor: "crates/engine/query/src/query_parse/parser.rs selected_operation_is_mutation; crates/entry-points/cli/src/commands/client/http_client/graphql.rs HttpClient::graphql; tools/integration-test/src/actions/query/request.rs Request::scope",
        model_ref: "SelectedGraphqlOperation.mutation_is_write / selected_read_is_not_write / unknown_named_is_write / selected_signer (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/entry-points/cli/tests/integration/http_client_tests.rs named_mutation_does_not_retry_after_lost_response, named_query_can_retry_even_after_a_mutation_definition; tools/integration-test/tests/testo/signature/caller_key.rs signature_in_process_graphql_update_signs_with_the_callers_key",
    },
];
