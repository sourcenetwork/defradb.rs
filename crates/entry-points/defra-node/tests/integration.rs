#[allow(dead_code)]
#[path = "support/clock.rs"]
mod clock;
#[path = "support/outcome.rs"]
mod outcome;
// Kept at the test crate root so `tools/code-shape`'s `test_result` lint
// recognizes `outcome::Result` returned by submodules as this test crate's Result.
#[allow(unused_imports)]
use outcome::Result;
#[cfg(feature = "p2p")]
#[path = "pinc_peers/mod.rs"]
mod pinc_peers;

#[cfg(feature = "p2p")]
#[path = "integration/access_hooks.rs"]
mod access_hooks;
#[path = "integration/aggregate_filters.rs"]
mod aggregate_filters;
#[path = "integration/blob_edit.rs"]
mod blob_edit;
#[path = "integration/blob_reader.rs"]
mod blob_reader;
#[path = "integration/blob_writer.rs"]
mod blob_writer;
#[path = "integration/caller_key_admission.rs"]
mod caller_key_admission;
#[path = "integration/commit_conflict.rs"]
mod commit_conflict;
#[cfg(feature = "p2p")]
#[path = "integration/commit_during_shutdown.rs"]
mod commit_during_shutdown;
#[path = "integration/compiled_queries.rs"]
mod compiled_queries;
#[path = "integration/datetime_update_revalidation.rs"]
mod datetime_update_revalidation;
#[path = "integration/definition_cids.rs"]
mod definition_cids;
#[path = "integration/document_save.rs"]
mod document_save;
#[path = "integration/embedded_signer.rs"]
mod embedded_signer;
#[path = "integration/in_filter_order.rs"]
mod in_filter_order;
#[path = "integration/issue_729_get_for_update_warning.rs"]
mod issue_729_get_for_update_warning;
#[path = "integration/issue_859_schema_migration.rs"]
mod issue_859_schema_migration;
#[path = "integration/json_update_revalidation.rs"]
mod json_update_revalidation;
#[path = "integration/legacy_store_rewrite.rs"]
mod legacy_store_rewrite;
#[cfg(feature = "p2p")]
#[path = "integration/merge_redrive.rs"]
mod merge_redrive;
#[path = "integration/mutation_input_variables.rs"]
mod mutation_input_variables;
#[cfg(feature = "p2p")]
#[path = "integration/network_runtime.rs"]
mod network_runtime;
#[path = "integration/old_blob_store.rs"]
mod old_blob_store;
#[path = "integration/on_pool.rs"]
mod on_pool;
#[path = "integration/one_to_one_primary.rs"]
mod one_to_one_primary;
#[path = "integration/ordinary_indexes.rs"]
mod ordinary_indexes;
#[cfg(feature = "p2p")]
#[path = "integration/p2p_merge_shutdown.rs"]
mod p2p_merge_shutdown;
#[cfg(feature = "p2p")]
#[path = "integration/peer_keyring.rs"]
mod peer_keyring;
#[cfg(feature = "p2p")]
#[path = "integration/pinc_sweep_shutdown.rs"]
mod pinc_sweep_shutdown;
#[path = "integration/point_read_query_path.rs"]
mod point_read_query_path;
#[path = "integration/purge.rs"]
mod purge;
#[cfg(feature = "p2p")]
#[path = "integration/push_on_process_runtime.rs"]
mod push_on_process_runtime;
#[path = "integration/relation_identity.rs"]
mod relation_identity;
#[cfg(feature = "p2p")]
#[path = "integration/se_owner.rs"]
mod se_owner;
#[path = "integration/shutdown.rs"]
mod shutdown;
#[cfg(feature = "p2p")]
#[path = "integration/stream_protocols.rs"]
mod stream_protocols;
#[cfg(feature = "http")]
#[path = "integration/subscription_shutdown.rs"]
mod subscription_shutdown;
#[path = "integration/transaction_guard.rs"]
mod transaction_guard;
#[path = "integration/v015_store_migration.rs"]
mod v015_store_migration;
#[path = "integration/vector_index_query_path.rs"]
mod vector_index_query_path;
#[path = "integration/vector_memory_budget.rs"]
mod vector_memory_budget;
#[path = "integration/vector_post_scan_filters.rs"]
mod vector_post_scan_filters;
#[path = "integration/view_truncate.rs"]
mod view_truncate;
