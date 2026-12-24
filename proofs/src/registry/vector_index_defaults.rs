use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "schema";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A vector index description's stored form is the normalized one:
        // Go's defaults filled in, and an empty algorithm or metric read as
        // the default. Normalizing is stable, so the stored form never drifts.
        family: "Vector index defaults",
        name: "normalize_idempotent / normalize_hnsw_fills / normalize_other_unchanged / empty_reads_default / nonempty_reads_itself: normalizing twice is normalizing once, an HNSW index is stored with every parameter set, any other index is untouched, and an empty string reads as the default",
        axis: Lean,
        anchor: "crates/foundation/schema/src/vector_index_defaults.rs VectorIndexDescription::normalized, empty_is_default",
        model_ref: "VectorIndexDefaults (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A DiskANN index that exists keeps the `lBuild` it was built with: one
        // stored without a DiskANN block runs with 100 and is read and
        // compared as 100, while a new index stores its number (64 unless it
        // asks for another), so a later change of the default moves nothing.
        // A backup restore stores the index as exported (a legacy one stores
        // nothing) and compares raw stored definitions.
        family: "Vector index defaults",
        name: "resolve_keeps_running / resolve_idempotent / create_then_resolve / unstored_runs_legacy / restore_keeps_running / restore_legacy_pair_distinct / kept_100_refuses_stored_64: reading an existing DiskANN index's lBuild down changes nothing it runs with, a created index's stored number is never moved by a later read, an index that stored nothing runs with 100, a restore that keeps the stored number keeps what the index runs with, an injective restore treats a legacy and an explicit-100 index as distinct definitions, and KeepSame refuses an SDL that says 100 against a stored 64",
        axis: Lean,
        anchor: "crates/foundation/schema/src/index.rs VectorIndexDescription::diskann_params, with_diskann_resolved; crates/database/db/src/index/manager/mod.rs create_index_of_kind_as; crates/database/db/src/index/duplicate.rs refuse_duplicate_index",
        model_ref: "DiskAnnLBuild (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
