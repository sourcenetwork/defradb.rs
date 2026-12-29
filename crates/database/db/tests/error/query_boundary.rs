use crate::error::{commit_query_error, index_write_query_error, transaction_error, Error};
use query::prepared::{PreparedInputKind, PreparedInputRequest};
use query::QueryError;

type QuerySink = fn(Error) -> QueryError;

fn index(error: Error) -> QueryError {
    index_write_query_error("create", error)
}

fn cause(kind: u8) -> QueryError {
    match kind {
        0 => QueryError::NeedsInput(PreparedInputRequest::new(
            PreparedInputKind::KmsKey,
            b"exact fixture request".as_slice(),
        )),
        1 => QueryError::transaction_conflict("fixture conflict"),
        2 => QueryError::permission_denied("fixture refusal"),
        3 => QueryError::transaction_retry_exhausted("fixture exhaustion"),
        4 => QueryError::Storage(storage::Error::from(std::io::Error::new(
            std::io::ErrorKind::StorageFull,
            "fixture full",
        ))),
        5 => QueryError::Storage(storage::Error::UniqueConstraintViolation),
        _ => unreachable!(),
    }
}

#[test]
fn owning_query_boundary_preserves_input_requests_and_wire_classifications() {
    let sinks: [QuerySink; 3] = [commit_query_error, index, transaction_error];
    for sink in sinks {
        for kind in 0..6 {
            let expected = cause(kind);
            let error = Error::QueryBoundary(cause(kind));
            assert_eq!(error.to_string(), expected.to_string());
            assert_eq!(error.is_txn_conflict(), kind == 1);
            assert_eq!(error.is_txn_retry_exhausted(), kind == 3);
            assert_eq!(error.is_storage_full(), kind == 4);
            assert_eq!(error.is_unique_constraint_violation(), kind == 5);
            let actual = sink(error);
            assert_eq!(
                std::mem::discriminant(&actual),
                std::mem::discriminant(&expected)
            );
            assert_eq!(actual.to_string(), expected.to_string());
            match (actual, expected) {
                (QueryError::NeedsInput(actual), QueryError::NeedsInput(expected)) => {
                    assert_eq!(actual, expected);
                }
                (actual, expected) => {
                    let actual = query::QueryResponseError::from_query_error(actual);
                    let expected = query::QueryResponseError::from_query_error(expected);
                    assert_eq!(
                        serde_json::to_value(actual).unwrap(),
                        serde_json::to_value(expected).unwrap()
                    );
                }
            }
        }
    }
}

#[test]
fn existing_query_context_keeps_its_prefix() {
    let error = Error::from(QueryError::permission_denied("fixture refusal"));
    assert!(matches!(error, Error::Query(_)));
    assert_eq!(
        error.to_string(),
        "query error: permission denied: fixture refusal"
    );
}

#[test]
fn merge_error_round_trip_keeps_control_variants_and_database_context() {
    let error = Error::from(crate::merge::MergeError::HistoryRequired);
    assert!(matches!(
        crate::merge::MergeError::from(error),
        crate::merge::MergeError::HistoryRequired
    ));
    let original = crate::merge::MergeError::Database(Error::Storage(storage::Error::TxnConflict));
    let message = original.to_string();
    let owned = Error::from(original);
    assert_eq!(owned.to_string(), message);
    match crate::merge::MergeError::from(owned) {
        crate::merge::MergeError::Database(source) => assert!(source.is_txn_conflict()),
        error => panic!("the database context changed: {error:?}"),
    }
}

/// An index update that failed for a reason of its own is not a unique
/// violation, whatever the update was of; only one whose source is is.
#[test]
fn an_index_update_is_a_unique_violation_only_when_its_source_is() {
    let update = |source: Error| Error::UpdateIndex {
        index: "idx".to_owned(),
        source: Box::new(source),
    };
    let unique = Error::UniqueViolation {
        doc_id: "doc".to_owned(),
        fields: ", a: 1".to_owned(),
    };
    assert!(matches!(
        index(update(unique)),
        QueryError::UniqueViolation(_)
    ));
    let closed = index(update(Error::Storage(storage::Error::DBClosed)));
    assert!(
        !matches!(closed, QueryError::UniqueViolation(_)),
        "{closed:?}"
    );
}
