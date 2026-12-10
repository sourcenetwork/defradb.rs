use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "query, db, http";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Subscription root open",
        name: "INV_SupportedOnly / INV_LegalCollection / INV_GraphqlError",
        axis: Tla,
        anchor: "crates/engine/query/src/subscription.rs root_shape; crates/database/db/src/stream/delivery/graphql.rs graphql; crates/surfaces/http/src/handlers/graphql/query.rs graphql_transactional, graphql_sse",
        model_ref: "MC_SubscriptionRootOpen_{Green,Red_Unchecked,Red_Underscore,Red_Encrypted,Red_HttpError,Red_QueryGate}.cfg",
        tiers: &[Behavioral],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_shapes.rs top_level_aggregate_subscription_is_refused_on_open, document_updates_subscription_is_refused_on_open, cursor_subscription_is_refused_on_open, encrypted_query_subscription_is_refused_on_open, underscore_collection_subscription_delivers_updates; crates/database/db/tests/stream/delivery_roots.rs unsupported_roots_send_one_graphql_error_then_complete_without_a_query",
    },
    Property {
        family: "Subscription root open",
        name: "SubscriptionRootOpen.underscore_is_collection / encrypted_refused / accepted_has_scope",
        axis: Lean,
        anchor: "crates/engine/query/src/subscription.rs root_shape, scope_root_field",
        model_ref: "SubscriptionRootOpen (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/subscription/unsupported_shapes.rs underscore_collection_subscription_delivers_updates, encrypted_query_subscription_is_refused_on_open; crates/engine/query/src/subscription.rs system_roots_without_subscription_scoping_are_refused_at_open_time",
    },
];
