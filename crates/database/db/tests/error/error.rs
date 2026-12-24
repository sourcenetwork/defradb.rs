use db::error::commit_query_error;
use db::error::index_write_query_error;
use db::error::Error;

#[test]
fn document_at_key_preserves_display_message() {
    let error = Error::document_at_key(
        b"doc-key",
        document::Error::CborDecode("bad cbor".to_string()),
    );

    assert!(matches!(error, Error::DocumentAtKey { .. }));
    assert_eq!(
        error.to_string(),
        "failed to deserialize document at key \"doc-key\": CBOR decode error: bad cbor"
    );
}

#[test]
fn collection_schema_json_preserves_display_message() {
    let source = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    let error = Error::collection_schema_json(
        "failed to deserialize schema for collection 'users'",
        source,
    );

    assert!(matches!(error, Error::CollectionSchemaJson { .. }));
    assert!(error
        .to_string()
        .starts_with("failed to deserialize schema for collection 'users': "));
}

#[test]
fn lens_config_json_preserves_display_message() {
    let source = serde_json::from_str::<serde_json::Value>("{").unwrap_err();
    let error = Error::lens_config_json("failed to serialize lens config", source);

    assert!(matches!(error, Error::LensConfigJson { .. }));
    assert!(error
        .to_string()
        .starts_with("failed to serialize lens config: "));
}

#[test]
fn text_decode_preserves_display_message() {
    let source = String::from_utf8(vec![0x80]).unwrap_err();
    let error = Error::text_decode("invalid version encoding", source);

    assert!(matches!(error, Error::TextDecode { .. }));
    assert!(error.to_string().starts_with("invalid version encoding: "));
}

#[test]
fn index_write_query_error_preserves_unique_constraint_message() {
    let error = Error::Storage(storage::Error::UniqueConstraintViolation);

    assert!(error.is_unique_constraint_violation());
    assert!(matches!(
        index_write_query_error("create", error),
        query::error::QueryError::UniqueViolation(message)
            if message == storage::corekv::UNIQUE_CONSTRAINT_VIOLATION_MESSAGE
    ));
}

#[test]
fn index_write_query_error_keeps_the_writer_of_a_unique_violation() {
    let message = format!(
        "{} DocID: bae-1, name: alice",
        storage::corekv::UNIQUE_CONSTRAINT_VIOLATION_MESSAGE
    );
    let error = Error::UniqueViolation {
        doc_id: "bae-1".into(),
        fields: ", name: alice".into(),
    };

    assert!(matches!(
        index_write_query_error("create", error),
        query::error::QueryError::UniqueViolation(text) if text == message
    ));
}

#[test]
fn index_update_preserves_its_writer_cause_and_client_message() {
    let error = Error::UpdateIndex {
        index: "by_name".into(),
        source: Box::new(Error::UniqueViolation {
            doc_id: "writer".into(),
            fields: ", name: Alice".into(),
        }),
    };
    assert!(error.is_unique_constraint_violation());
    let source = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<Box<Error>>())
        .map(Box::as_ref)
        .expect("retain the typed unique-index cause");
    assert!(matches!(source, Error::UniqueViolation { doc_id, fields }
        if doc_id == "writer" && fields == ", name: Alice"));
    let response = index_write_query_error("update", error);
    assert!(
        matches!(response, query::QueryError::UniqueViolation(message) if message ==
        "failed to update index: can not index a doc's field(s) that violates unique index. DocID: writer, name: Alice. IndexName: by_name")
    );
}

#[test]
fn commit_query_error_preserves_transaction_conflict_type() {
    let error = Error::Storage(storage::Error::TxnConflict);

    assert!(matches!(
        commit_query_error(error),
        query::error::QueryError::TransactionConflict(_)
    ));
}

#[test]
fn commit_query_error_preserves_retry_exhaustion_as_final_error() {
    let conflict = storage::corekv::TransactionConflict {
        access: regolith::Access::Read,
        winning_write: regolith::WriteKind::Put,
        observed_seq: 4,
        latest_seq: 5,
    };
    let error = Error::Storage(storage::Error::TxnRetryExhausted(conflict));

    assert!(matches!(
        commit_query_error(error),
        query::error::QueryError::TransactionRetryExhausted(_)
    ));
}

#[test]
fn newly_owned_datastore_relays_keep_storage_full_classification() {
    let source = storage::Error::from(std::io::Error::new(std::io::ErrorKind::StorageFull, "full"));
    let error = Error::from(datastore::Error::Engine(source));
    assert!(matches!(error, Error::Storage(_)));
    assert!(error.is_storage_full());
    let response = query::QueryResponseError::from_query_error(commit_query_error(error));
    assert_eq!(
        response.code(),
        Some(query::executor::STORAGE_FULL_ERROR_CODE)
    );
}

#[test]
fn newly_owned_datastore_exhaustion_keeps_retry_classification() {
    let conflict = storage::corekv::TransactionConflict {
        access: regolith::Access::ReadForUpdate,
        winning_write: regolith::WriteKind::Delete,
        observed_seq: 4,
        latest_seq: 9,
    };
    let error = Error::from(datastore::Error::Exhausted(conflict));
    assert!(matches!(
        error,
        Error::Storage(storage::Error::TxnRetryExhausted(_))
    ));
    assert!(error.is_txn_retry_exhausted());
    assert_eq!(
        error.to_string(),
        format!(
            "storage error: {}",
            storage::Error::TxnRetryExhausted(conflict)
        )
    );
}

#[test]
fn commit_and_index_errors_keep_the_storage_full_wire_code() {
    for datastore in [false, true] {
        for commit in [false, true] {
            let cause =
                storage::Error::from(std::io::Error::new(std::io::ErrorKind::StorageFull, "full"));
            let error = if datastore {
                Error::Datastore(datastore::Error::Storage(cause))
            } else {
                Error::Storage(cause)
            };
            assert!(error.is_storage_full());
            let error = if commit {
                commit_query_error(error)
            } else {
                index_write_query_error("index write", error)
            };
            let response = query::QueryResponseError::from_query_error(error);
            assert_eq!(
                response.code(),
                Some(query::executor::STORAGE_FULL_ERROR_CODE)
            );
            assert!(response.message.contains(if commit {
                "commit error"
            } else {
                "index write error"
            }));
        }
    }
}

#[test]
fn existing_datastore_context_keeps_its_typed_source_and_message() {
    let error = Error::from(datastore::Error::Storage(storage::Error::NotFound));
    assert!(matches!(
        error,
        Error::Datastore(datastore::Error::Storage(storage::Error::NotFound))
    ));
    assert_eq!(
        error.to_string(),
        "datastore error: storage error: key not found"
    );
    let source = std::error::Error::source(&error)
        .and_then(|source| source.downcast_ref::<datastore::Error>())
        .expect("the facade retains the datastore's original context");
    assert!(matches!(
        source,
        datastore::Error::Storage(storage::Error::NotFound)
    ));
}

#[test]
fn se_storage_boundary_keeps_retry_merge_and_wire_classification() {
    let conflict = storage::corekv::TransactionConflict {
        access: regolith::Access::ReadForUpdate,
        winning_write: regolith::WriteKind::Put,
        observed_seq: 3,
        latest_seq: 4,
    };
    let causes = [
        storage::Error::TxnConflict,
        storage::Error::TxnRetryExhausted(conflict),
        storage::Error::UniqueConstraintViolation,
        storage::Error::from(std::io::Error::new(std::io::ErrorKind::StorageFull, "full")),
    ];
    for cause in causes {
        let legacy = Error::Storage(cause.clone());
        let owned = Error::SeArtifactStorage(cause.clone());
        let facts = |error: &Error| {
            (
                error.is_txn_conflict(),
                error.is_txn_retry_exhausted(),
                error.is_unique_constraint_violation(),
                error.is_storage_full(),
            )
        };
        assert_eq!(facts(&owned), facts(&legacy));
        assert_eq!(
            db::merge::MergeError::Database(owned).fails_block(),
            db::merge::MergeError::Database(legacy).fails_block(),
        );
        for commit in [false, true] {
            let legacy = Error::Storage(cause.clone());
            let owned = Error::SeArtifactStorage(cause.clone());
            let (legacy, owned) = if commit {
                (commit_query_error(legacy), commit_query_error(owned))
            } else {
                (
                    index_write_query_error("create", legacy),
                    index_write_query_error("create", owned),
                )
            };
            let legacy = query::QueryResponseError::from_query_error(legacy);
            let owned = query::QueryResponseError::from_query_error(owned);
            assert_eq!(
                serde_json::to_value(owned).unwrap(),
                serde_json::to_value(legacy).unwrap()
            );
        }
    }
}

/// HTTP and P2P render the same answer, so a conflict has one text on both.
#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.same_results")]
fn a_conflict_answers_in_one_text_whatever_it_was() {
    let answer = query::error::ErrorAnswer::from(&Error::Storage(storage::Error::TxnConflict));
    assert_eq!(answer.message, query::executor::TXN_CONFLICT_MESSAGE);
    assert_eq!(answer.kind.status(), 409);
}

#[test]
#[mantra_macros::req_test("defra.http.worker_failure")]
fn work_that_did_not_finish_on_its_worker_is_the_nodes_failure() {
    let answer = |error| query::error::ErrorAnswer::from(&Error::Worker(error));
    let stopping = answer(workers::Error::ShutDown);
    assert_eq!(stopping.kind.status(), 503);
    assert_eq!(stopping.message, "the node is shutting down; try again");
    let failed = answer(workers::Error::TimedOut);
    assert_eq!(failed.kind.status(), 500);
    assert_eq!(
        failed.message,
        "the request failed on an internal error; see the node's log"
    );
}
