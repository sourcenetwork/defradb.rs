mod common;

#[path = "integration/allowed_origin_audience.rs"]
mod allowed_origin_audience;
#[path = "integration/chunk_event_access.rs"]
mod chunk_event_access;
#[path = "integration/collection_selectors.rs"]
mod collection_selectors;
#[path = "integration/collection_version_delete.rs"]
mod collection_version_delete;
#[path = "integration/commit_bound.rs"]
mod commit_bound;
#[path = "integration/concurrency_limit.rs"]
mod concurrency_limit;
#[path = "integration/filter_origin_injection.rs"]
mod filter_origin_injection;
#[path = "integration/go_request_contracts.rs"]
mod go_request_contracts;
#[path = "integration/go_route_paths.rs"]
mod go_route_paths;
#[path = "integration/graphql_sse_recovery.rs"]
mod graphql_sse_recovery;
#[path = "integration/identity_extractor_tests.rs"]
mod identity_extractor_tests;
#[path = "integration/node_identity_registry.rs"]
mod node_identity_registry;
#[path = "integration/policy_attachment_status.rs"]
mod policy_attachment_status;
#[path = "integration/pool_failures.rs"]
mod pool_failures;
#[path = "integration/replicator_completion.rs"]
mod replicator_completion;
#[path = "integration/replicator_event_access.rs"]
mod replicator_event_access;
#[path = "integration/request_admission.rs"]
mod request_admission;
#[path = "integration/request_bearer_scope.rs"]
mod request_bearer_scope;
#[path = "integration/request_scope.rs"]
mod request_scope;
#[path = "integration/request_timeout.rs"]
mod request_timeout;
#[path = "integration/route_permission_matching.rs"]
mod route_permission_matching;
#[path = "integration/route_permissions.rs"]
mod route_permissions;
#[path = "integration/sse_ends_when_closing.rs"]
mod sse_ends_when_closing;
#[path = "integration/subscription_collection_skip.rs"]
mod subscription_collection_skip;
#[path = "integration/transaction_outcome.rs"]
mod transaction_outcome;
#[path = "integration/unversioned_api_mount.rs"]
mod unversioned_api_mount;
#[path = "integration/vector_index_api.rs"]
mod vector_index_api;
