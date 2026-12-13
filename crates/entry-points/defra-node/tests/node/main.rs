//! The node integration tests in one binary.

#[cfg(feature = "p2p")]
#[path = "../support/clock.rs"]
mod clock;
#[path = "../support/outcome.rs"]
mod outcome;

#[path = "../access_hooks.rs"]
mod access_hooks;
#[path = "../aggregate_filters.rs"]
mod aggregate_filters;
#[path = "../background_tasks.rs"]
mod background_tasks;
#[path = "../branchable_sdl.rs"]
mod branchable_sdl;
#[path = "../caller_key_admission.rs"]
mod caller_key_admission;
#[path = "../commit_conflict.rs"]
mod commit_conflict;
#[path = "../commit_during_shutdown.rs"]
mod commit_during_shutdown;
#[path = "../compiled_queries.rs"]
mod compiled_queries;
#[path = "../custom_crdt/main.rs"]
mod custom_crdt;
#[path = "../datetime_update_revalidation.rs"]
mod datetime_update_revalidation;
#[path = "../definition_cids.rs"]
mod definition_cids;
#[path = "../document_save.rs"]
mod document_save;
#[path = "../embedded_signer.rs"]
mod embedded_signer;
#[path = "../execute_as_signing.rs"]
mod execute_as_signing;
#[path = "../in_filter_order.rs"]
mod in_filter_order;
#[path = "../issue_729_get_for_update_warning.rs"]
mod issue_729_get_for_update_warning;
#[path = "../issue_859_schema_migration.rs"]
mod issue_859_schema_migration;
#[path = "../json_update_revalidation.rs"]
mod json_update_revalidation;
#[path = "../large_custom_write.rs"]
mod large_custom_write;
#[path = "../legacy_store_rewrite.rs"]
mod legacy_store_rewrite;
#[path = "../merge_redrive.rs"]
mod merge_redrive;
#[path = "../mutation_input_variables.rs"]
mod mutation_input_variables;
#[path = "../nac_embedded_test.rs"]
mod nac_embedded_test;
#[path = "../network_runtime.rs"]
mod network_runtime;
#[path = "../node_drop.rs"]
mod node_drop;
#[path = "../on_pool.rs"]
mod on_pool;
#[path = "../one_to_one_primary.rs"]
mod one_to_one_primary;
#[path = "../ordinary_indexes.rs"]
mod ordinary_indexes;
#[path = "../p2p_merge_shutdown.rs"]
mod p2p_merge_shutdown;
#[path = "../peer_keyring.rs"]
mod peer_keyring;
#[path = "../pinc_sweep_shutdown.rs"]
mod pinc_sweep_shutdown;
#[path = "../point_read_query_path.rs"]
mod point_read_query_path;
#[path = "../purge.rs"]
mod purge;
#[path = "../push_on_process_runtime.rs"]
mod push_on_process_runtime;
#[path = "../relation_identity.rs"]
mod relation_identity;
#[path = "../se_owner.rs"]
mod se_owner;
#[path = "../shutdown.rs"]
mod shutdown;
#[path = "../subscription_shutdown.rs"]
mod subscription_shutdown;
#[path = "../transaction_guard.rs"]
mod transaction_guard;
#[path = "../transaction_signing_test.rs"]
mod transaction_signing_test;
#[path = "../v015_store_migration.rs"]
mod v015_store_migration;
#[path = "../vector_index_query_path.rs"]
mod vector_index_query_path;
#[path = "../vector_memory_budget.rs"]
mod vector_memory_budget;
#[path = "../vector_post_scan_filters.rs"]
mod vector_post_scan_filters;
#[path = "../vector_sweep.rs"]
mod vector_sweep;
#[path = "../view_truncate.rs"]
mod view_truncate;
#[path = "../write_validation_once.rs"]
mod write_validation_once;
