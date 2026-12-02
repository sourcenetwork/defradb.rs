use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "Async embedding queue",
        name: "INV_NoStaleGenerated / INV_CommittedOwed / INV_NoLostOwed / INV_NoExplicitOverwrite / INV_RestartKeepsOwed / LIVE_Drains — a write landing between the drain's read and its write never gets the older answer, a committed async write keeps a durable owed record, a provider failure and restart do not drop it, the drain never overwrites an explicit vector, and a fair drain finishes once the provider is available",
        axis: Tla,
        anchor: "crates/database/db/src/search/async_embedding/mod.rs owe_pending, replay_context; crates/database/db/src/write/doc.rs DbDocMutator::create_as; crates/database/db/src/search/async_embedding/drain.rs prepare, drain_pending, write_vector; crates/database/db/src/search/async_embedding/task.rs start_embedding_task, run_embedding_drain; crates/engine/storage/src/keys/datastore/embedding_key.rs embedding_pending_log",
        model_ref: "MC_AsyncEmbeddings_{Green,Red_NoAppend,Red_NoRequeue,Red_NoVectorCheck,Red_NoSourceCheck,Red_NoPersist}.cfg",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/mutation/add/embeddings/asynchronous.rs a_document_written_with_async_embeddings_becomes_searchable, a_later_explicit_vector_is_not_overwritten_by_the_deferred_answer, a_provider_failure_leaves_the_write_committed_and_is_retried, pending_embedding_survives_a_restart; tools/integration-test/tests/testo/mutation/update/embeddings/asynchronous.rs an_update_clears_the_old_vector_and_embeds_after_commit",
    },
    Property {
        family: "Async embedding queue",
        name: "decode_encode / changed_vector_blocks_write / unchanged_vector_allows_write — a queue record reads back with every field unchanged, and an answer is written only while the current vector still matches the expected one",
        axis: Lean,
        anchor: "crates/database/db/src/search/async_embedding/record.rs PendingEmbedding, encode, decode; crates/database/db/src/search/async_embedding/drain.rs prepare, write_vector",
        model_ref: "AsyncEmbeddingRecord (lake build)",
        tiers: &[Boundary],
        bound_by: "tools/integration-test/tests/testo/mutation/add/embeddings/asynchronous.rs pending_embedding_survives_a_restart; tools/integration-test/tests/testo/mutation/update/embeddings/asynchronous.rs an_update_clears_the_old_vector_and_embeds_after_commit",
    },
];
