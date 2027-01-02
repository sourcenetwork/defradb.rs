//! `_jsonConflicts` answers only for a document the app's read validator lets
//! the caller read: a denied document yields no rows and is never fetched.

use std::sync::Arc;

use async_trait::async_trait;
use regolith::sync::SegQueue;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind};

use crate::access_hooks::{ReadRequest, ReadValidator};
use crate::executor::{QueryExecutor, QueryRequest};
use crate::runner::QueryRunner;
use crate::test_utils::MockFetcher;

/// Refuses every read, recording the DocID each was asked about.
#[derive(Default)]
struct Asked(SegQueue<String>);

#[async_trait]
impl ReadValidator for Asked {
    fn governs(&self, _: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &ReadRequest<'_>) -> crate::Result<bool> {
        self.0.push(request.doc_id.to_owned());
        Ok(false)
    }
}

struct DenyAll;

#[async_trait]
impl ReadValidator for DenyAll {
    fn governs(&self, _: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &ReadRequest<'_>) -> crate::Result<bool> {
        self.may_read_message(request)
            .await
            .map_err(crate::error::QueryError::execution)
    }
}
impl DenyAll {
    async fn may_read_message(&self, _: &ReadRequest<'_>) -> std::result::Result<bool, String> {
        Ok(false)
    }
}

fn notes() -> CollectionVersion {
    CollectionVersion::new(
        "Note",
        "v1",
        "coll-note",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "meta", FieldKind::json(), CType::Json),
        ],
    )
}

const QUERY: &str =
    r#"query { _jsonConflicts(collection: "Note", docID: "bae-note", field: "meta") { path } }"#;

#[test]
fn a_document_the_read_validator_denies_has_no_conflicts() {
    workers::block_on(async {
        // The mock fetcher cannot read conflicts, so a fetch answers with an error.
        let open = QueryRunner::new(MockFetcher::new(), vec![notes()]);
        assert!(open.execute(QueryRequest::new(QUERY)).await.has_errors());

        let denied = QueryRunner::new(MockFetcher::new(), vec![notes()])
            .with_read_validator(Arc::new(DenyAll));
        let response = denied.execute(QueryRequest::new(QUERY)).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            Some(serde_json::json!({ "_jsonConflicts": [] }))
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.document_access")]
fn a_spelled_doc_id_reaches_the_read_check_canonical() {
    const UUID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";
    workers::block_on(async {
        let asked = Arc::new(Asked::default());
        let runner = QueryRunner::new(MockFetcher::new(), vec![notes()])
            .with_read_validator(asked.clone());
        let query = format!(
            r#"query {{ _jsonConflicts(collection: "Note", docID: "bae-urn:uuid:{}", field: "meta") {{ path }} }}"#,
            UUID.to_ascii_uppercase()
        );
        let response = runner.execute(QueryRequest::new(query)).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(asked.0.pop(), Some(format!("bae-{UUID}")));
        assert_eq!(asked.0.pop(), None);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_spelling.document_access")]
fn a_spelled_doc_id_is_decided_by_the_documents_access() {
    const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const BOB: &str = "did:key:z6MkfDbWgu6PsKjEzQqNN2qS4o9J9JrA4bAr4wVHy29zPUWg";
    const DOC: &str = "bae-0f8fad5b-d9cb-469f-a165-70867728950e";
    let query = r#"query { _jsonConflicts(collection: "Note", docID: "bae-0F8FAD5B-D9CB-469F-A165-70867728950E", field: "meta") { path } }"#;
    workers::block_on(async {
        let acp = Arc::new(acp::LocalDocumentACP::new(Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let alice = identity::Did::new(ALICE).unwrap();
        let bob = identity::Did::new(BOB).unwrap();
        acp::DocumentACP::register_doc_object(acp.as_ref(), &alice, "policy", "notes", DOC, &[])
            .await
            .unwrap();
        let mut protected = notes();
        protected.policy = Some(schema::PolicyDescription::new("policy", "notes"));
        let runner = QueryRunner::new(MockFetcher::new(), vec![protected]).with_acp(acp.clone());
        let ask = |caller: identity::Did| {
            runner.execute(QueryRequest::new(query).with_identity(Some(caller)))
        };
        let response = ask(bob.clone()).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            Some(serde_json::json!({ "_jsonConflicts": [] }))
        );

        // The mock fetcher cannot read conflicts: the owner, and a caller
        // granted `reader`, get as far as the fetch.
        let messages = |response: crate::QueryResponse| {
            response
                .errors
                .into_iter()
                .map(|error| error.message)
                .collect::<Vec<_>>()
        };
        let unhidden = QueryRunner::new(MockFetcher::new(), vec![notes()]);
        let fetched = messages(unhidden.execute(QueryRequest::new(query)).await);
        assert!(!fetched.is_empty());
        assert_eq!(messages(ask(alice.clone()).await), fetched);
        acp::DocumentACP::add_actor_relationship(
            acp.as_ref(),
            &alice,
            &bob,
            "policy",
            "notes",
            DOC,
            "reader",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(messages(ask(bob).await), fetched);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.read")]
fn an_old_doc_id_reaches_the_access_checks_as_its_document() {
    const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
    const BOB: &str = "did:key:z6MkfDbWgu6PsKjEzQqNN2qS4o9J9JrA4bAr4wVHy29zPUWg";
    const OLD: &str = "bae-22222222-2222-5222-8222-222222222222";
    const NEW: &str = "bae-0f8fad5b-d9cb-469f-a165-70867728950e";
    let query = format!(
        r#"query {{ _jsonConflicts(collection: "Note", docID: "{OLD}", field: "meta") {{ path }} }}"#
    );
    let fetcher = || {
        let fetcher = MockFetcher::new();
        fetcher.keep_alias(OLD, NEW);
        fetcher
    };
    workers::block_on(async {
        let asked = Arc::new(Asked::default());
        let runner = QueryRunner::new(fetcher(), vec![notes()]).with_read_validator(asked.clone());
        let response = runner.execute(QueryRequest::new(query.clone())).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(asked.0.pop(), Some(NEW.to_owned()));

        let acp = Arc::new(acp::LocalDocumentACP::new(Arc::new(
            acp::MemoryAcpStore::new(),
        )));
        let alice = identity::Did::new(ALICE).unwrap();
        let bob = identity::Did::new(BOB).unwrap();
        acp::DocumentACP::register_doc_object(acp.as_ref(), &alice, "policy", "notes", NEW, &[])
            .await
            .unwrap();
        let mut protected = notes();
        protected.policy = Some(schema::PolicyDescription::new("policy", "notes"));
        let runner = QueryRunner::new(fetcher(), vec![protected]).with_acp(acp.clone());
        let ask = |caller: identity::Did| {
            runner.execute(QueryRequest::new(query.clone()).with_identity(Some(caller)))
        };
        // The mock fetcher cannot read conflicts, so a fetch answers with an
        // error: a caller the document hides gets no rows and no fetch.
        let response = ask(bob.clone()).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            Some(serde_json::json!({ "_jsonConflicts": [] }))
        );

        // The owner, and a caller granted `reader`, get as far as the fetch.
        let messages = |response: crate::QueryResponse| {
            response
                .errors
                .into_iter()
                .map(|error| error.message)
                .collect::<Vec<_>>()
        };
        let unhidden = QueryRunner::new(fetcher(), vec![notes()]);
        let unread = messages(unhidden.execute(QueryRequest::new(query.clone())).await);
        assert!(!unread.is_empty());
        assert_eq!(messages(ask(alice.clone()).await), unread);
        acp::DocumentACP::add_actor_relationship(
            acp.as_ref(),
            &alice,
            &bob,
            "policy",
            "notes",
            NEW,
            "reader",
            &[],
        )
        .await
        .unwrap();
        assert_eq!(messages(ask(bob).await), unread);
    })
    .unwrap()
}
