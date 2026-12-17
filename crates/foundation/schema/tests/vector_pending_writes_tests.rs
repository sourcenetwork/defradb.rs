//! Which vector indexes hold a write apart from the graph a search walks.
//!
//! `includePending: false` is answered from the index only where the index
//! keeps such writes, so this property is what decides whether the option
//! changes a query or must be refused.

use schema::{DistanceMetric, VectorAlgorithm, VectorIndexDescription, VectorIndexMaintenance};

/// Only the FreshDiskANN graph keeps a pending set; every other engine inserts
/// into the structure a search walks.
#[test]
fn only_diskann_keeps_its_own_pending_writes() {
    for algorithm in VectorAlgorithm::ALL {
        assert_eq!(
            algorithm.keeps_pending_writes(),
            *algorithm == VectorAlgorithm::DiskAnn,
            "{}",
            algorithm.as_str()
        );
    }
}

/// A deferred index keeps its backlog whatever its engine, and the default
/// description is synchronous, so a plain HNSW index keeps nothing and
/// `includePending` changes none of its queries.
#[test]
fn a_deferred_index_keeps_pending_writes_whatever_its_algorithm() {
    for algorithm in VectorAlgorithm::ALL {
        for maintenance in VectorIndexMaintenance::ALL {
            let vector =
                VectorIndexDescription::with_defaults(*algorithm, DistanceMetric::Cosine, 3);
            let vector = VectorIndexDescription {
                maintenance: *maintenance,
                ..vector
            };
            let expected = *algorithm == VectorAlgorithm::DiskAnn
                || *maintenance == VectorIndexMaintenance::Deferred;
            assert_eq!(
                vector.keeps_pending_writes(),
                expected,
                "{} with {}",
                algorithm.as_str(),
                maintenance.as_str()
            );
        }
    }

    let default =
        VectorIndexDescription::with_defaults(VectorAlgorithm::Hnsw, DistanceMetric::Cosine, 3);
    assert_eq!(default.maintenance, VectorIndexMaintenance::Sync);
    assert!(!default.keeps_pending_writes());
}
