#[allow(dead_code)]
mod common;

#[path = "integration/acp_subject_soundness.rs"]
mod acp_subject_soundness;
#[path = "integration/admin_revoke_atomic.rs"]
mod admin_revoke_atomic;
#[path = "integration/collection_scope_eval.rs"]
mod collection_scope_eval;
#[path = "integration/cross_impl_tests.rs"]
mod cross_impl_tests;
#[path = "integration/cross_object_ttu.rs"]
mod cross_object_ttu;
#[path = "integration/doc_id_spelling.rs"]
mod doc_id_spelling;
#[path = "integration/exact_observation.rs"]
mod exact_observation;
#[path = "integration/individual_actor_relation.rs"]
mod individual_actor_relation;
#[path = "integration/link_gate.rs"]
mod link_gate;
#[path = "integration/local_tests.rs"]
mod local_tests;
#[path = "integration/nac_policy_upgrade.rs"]
mod nac_policy_upgrade;
#[path = "integration/nac_tests.rs"]
mod nac_tests;
#[path = "integration/node_access_writes.rs"]
mod node_access_writes;
#[path = "integration/persistent_tests.rs"]
mod persistent_tests;
#[path = "integration/policy_collection_section.rs"]
mod policy_collection_section;
#[path = "integration/policy_counter_tests.rs"]
mod policy_counter_tests;
#[path = "integration/policy_nonce_tests.rs"]
mod policy_nonce_tests;
#[path = "integration/policy_schema.rs"]
mod policy_schema;
#[path = "integration/policy_specification.rs"]
mod policy_specification;
#[path = "integration/read_access_tests.rs"]
mod read_access_tests;
#[path = "integration/register_race.rs"]
mod register_race;
#[path = "integration/relation_tests.rs"]
mod relation_tests;
#[path = "integration/store_tests.rs"]
mod store_tests;
#[path = "integration/subject_index.rs"]
mod subject_index;
#[path = "integration/transaction_scope.rs"]
mod transaction_scope;
#[path = "integration/zanzibar_acp_tests.rs"]
mod zanzibar_acp_tests;
#[path = "integration/zanzibar_engine_tests.rs"]
mod zanzibar_engine_tests;
#[path = "integration/zanzibar_expression_tests.rs"]
mod zanzibar_expression_tests;
#[path = "integration/zanzibar_stress_complex.rs"]
mod zanzibar_stress_complex;
#[path = "integration/zanzibar_stress_cycles.rs"]
mod zanzibar_stress_cycles;
#[path = "integration/zanzibar_stress_deep.rs"]
mod zanzibar_stress_deep;
#[path = "integration/zanzibar_stress_edge.rs"]
mod zanzibar_stress_edge;
#[path = "integration/zanzibar_tests.rs"]
mod zanzibar_tests;
#[path = "integration/zanzibar_types_tests.rs"]
mod zanzibar_types_tests;
