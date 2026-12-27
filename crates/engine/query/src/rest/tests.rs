use std::sync::Arc;

use document::{DocID, Document, NormalValue};
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

use super::*;
use crate::error::QueryError;
use crate::test_utils::MockFetcher;

#[test]
fn test_rest_error_display() {
    let err = RestError::collection_not_found("Users");
    assert_eq!(err.to_string(), "collection not found: Users");

    let err = RestError::document_not_found("bae-123");
    assert_eq!(err.to_string(), "document not found: bae-123");

    let err = RestError::invalid_doc_id("invalid");
    assert_eq!(err.to_string(), "invalid document ID: invalid");

    let err = RestError::invalid_input("missing field");
    assert_eq!(err.to_string(), "invalid input: missing field");

    let err = RestError::permission_denied("access denied");
    assert_eq!(err.to_string(), "permission denied: access denied");

    let err = RestError::internal("storage failure");
    assert_eq!(err.to_string(), "internal error: storage failure");
}

#[test]
fn test_rest_error_from_query_error() {
    let err = QueryError::collection_not_found("Users");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::CollectionNotFound(_)));

    let err = QueryError::DocumentNotFound("bae-123".into());
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::DocumentNotFound(_)));

    let err = QueryError::parse("unexpected token");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::InvalidInput(_)));
    assert!(rest_err.to_string().contains("parse error"));

    let err = QueryError::invalid_filter("bad condition");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::InvalidInput(_)));
    assert!(rest_err.to_string().contains("invalid filter"));

    let err = QueryError::unknown_field("foo");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::InvalidInput(_)));
    assert!(rest_err.to_string().contains("foo"));

    let err = QueryError::TypeMismatch {
        expected: "String".into(),
        actual: "Int".into(),
    };
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::InvalidInput(_)));
    assert!(rest_err.to_string().contains("type mismatch"));

    let err = QueryError::RequiredFieldMissing("name".into());
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::InvalidInput(_)));
    assert!(rest_err.to_string().contains("required field missing"));

    let err = QueryError::permission_denied("not authorized");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::PermissionDenied(_)));

    let err = QueryError::acp_registration_failed("bae-123", "policy error");
    let rest_err: RestError = err.into();
    assert!(matches!(rest_err, RestError::PermissionDenied(_)));
    assert!(rest_err.to_string().contains("ACP registration failed"));
}

/// A document ID a test can name, in the `bae-<uuid>` form.
const DOC_ID: &str = "bae-00000000-0000-7000-8000-000000000001";
/// An ID no document in a test holds.
const MISSING_ID: &str = "bae-00000000-0000-7000-8000-000000000009";

fn recording() -> CollectionVersion {
    CollectionVersion::new(
        "Recording",
        "v1",
        "coll-recording",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "title", FieldKind::string(), CType::LwwRegister),
            FieldDescription::new("3", "audio", FieldKind::blob(), CType::LwwRegister),
        ],
    )
}

/// REST reads over a node holding `docs`, named by their ID.
fn rest_over(docs: &[(&str, Option<&[u8]>)]) -> RestOperationsImpl {
    let fetcher = MockFetcher::new();
    for (id, audio) in docs {
        let collection = recording();
        let mut doc = Document::new(collection);
        doc.set_id(DocID::from_string(id).expect("a document ID"));
        doc.set("title", NormalValue::String("talk".to_owned()))
            .unwrap();
        if let Some(audio) = audio {
            doc.set(
                "audio",
                NormalValue::Blob(defra_core::BlobValue::inline(audio.to_vec())),
            )
            .unwrap();
        }
        fetcher.add_doc("Recording", doc);
    }
    let runner = crate::runner::QueryRunner::new(fetcher, vec![recording()]);
    RestOperationsImpl::new(Arc::new(runner))
}

#[test]
fn get_blob_refuses_a_field_the_collection_lacks() {
    workers::block_on(async {
        let rest = rest_over(&[(DOC_ID, Some(b"hello"))]);

        let error = rest
            .get_blob("Recording", DOC_ID, "bogus", None, None)
            .await
            .unwrap_err();

        assert_eq!(error.to_string(), "field not found: Recording.bogus");
    })
    .unwrap()
}

#[test]
fn get_blob_refuses_a_field_that_is_no_blob() {
    workers::block_on(async {
        let rest = rest_over(&[(DOC_ID, Some(b"hello"))]);

        let error = rest
            .get_blob("Recording", DOC_ID, "title", None, None)
            .await
            .unwrap_err();

        // The HTTP layer renders this variant as a 400 whose text is this one.
        let QueryError::Rest(source) = &error else {
            panic!("{error:?}");
        };
        let RestError::InvalidInput(message) = &**source else {
            panic!("{error:?}");
        };
        assert_eq!(message, "field is not a Blob. Field: Recording.title");
    })
    .unwrap()
}

/// No row is Go's 404: the HTTP layer renders this variant as `document not
/// found or not authorized: <docID>`.
#[test]
fn get_blob_refuses_a_document_it_has_no_row_for() {
    workers::block_on(async {
        let rest = rest_over(&[(DOC_ID, Some(b"hello"))]);

        let error = rest
            .get_blob("Recording", MISSING_ID, "audio", None, None)
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            format!("document not found: {MISSING_ID}")
        );
        assert!(
            matches!(
                &error,
                QueryError::Rest(source) if matches!(**source, RestError::DocumentNotFound(_))
            ),
            "{error:?}"
        );
    })
    .unwrap()
}

#[test]
fn get_blob_refuses_a_field_with_no_value() {
    workers::block_on(async {
        let rest = rest_over(&[(DOC_ID, None)]);

        let error = rest
            .get_blob("Recording", DOC_ID, "audio", None, None)
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "field has no value. Field: Recording.audio"
        );
    })
    .unwrap()
}

#[test]
fn a_quote_in_an_argument_does_not_leave_it() {
    workers::block_on(async {
        let rest = rest_over(&[(DOC_ID, Some(b"hello"))]);
        let quoted = r#"x") { _docID } }"#;

        let from_id = rest
            .get_blob("Recording", quoted, "audio", None, None)
            .await
            .unwrap_err();
        assert!(
            from_id.to_string().contains(quoted),
            "the quote left its argument: {from_id}"
        );

        let from_version = rest
            .get_blob("Recording", DOC_ID, "audio", Some(quoted), None)
            .await
            .unwrap_err();
        assert!(
            !from_version.to_string().contains(DOC_ID),
            "the quote answered another query's data: {from_version}"
        );
    })
    .unwrap()
}
