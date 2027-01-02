mod common;

#[path = "integration/cli_surface_tests.rs"]
mod cli_surface_tests;
#[path = "integration/client_reply.rs"]
mod client_reply;
#[path = "integration/client_tests.rs"]
mod client_tests;
#[path = "integration/config_sections_tests.rs"]
mod config_sections_tests;
#[path = "integration/config_tests.rs"]
mod config_tests;
#[path = "integration/config_types_tests.rs"]
mod config_types_tests;
#[path = "integration/doc_acp_server.rs"]
mod doc_acp_server;
#[path = "integration/document_get_blob.rs"]
mod document_get_blob;
#[path = "integration/go_config.rs"]
mod go_config;
#[path = "integration/go_datastore.rs"]
mod go_datastore;
#[path = "integration/http_client_tests.rs"]
mod http_client_tests;
#[path = "integration/hub.rs"]
mod hub;
#[path = "integration/identity_token.rs"]
mod identity_token;
#[path = "integration/index_output.rs"]
mod index_output;
#[path = "integration/index_vector_args.rs"]
mod index_vector_args;
#[path = "integration/node_identity_tests.rs"]
mod node_identity_tests;
#[path = "integration/query_envelope.rs"]
mod query_envelope;
#[path = "integration/retry_config.rs"]
mod retry_config;
#[path = "integration/server_dump_tests.rs"]
mod server_dump_tests;
#[path = "integration/start_tests.rs"]
mod start_tests;
#[cfg(unix)]
#[path = "integration/startup_warnings.rs"]
mod startup_warnings;
#[path = "integration/storage_stats.rs"]
mod storage_stats;
#[path = "integration/store_compaction.rs"]
mod store_compaction;
#[path = "integration/tls_tests.rs"]
mod tls_tests;
#[path = "integration/vector_memory_budget.rs"]
mod vector_memory_budget;
#[path = "integration/vector_merge_workers.rs"]
mod vector_merge_workers;
#[path = "integration/view_go_wire.rs"]
mod view_go_wire;
#[cfg(unix)]
#[path = "integration/view_server_checks.rs"]
mod view_server_checks;
