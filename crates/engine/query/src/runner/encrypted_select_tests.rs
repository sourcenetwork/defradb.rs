//! `encrypted_<Collection>` exists only with searchable encryption on (a wired
//! SE transport), matching Go, which generates the field only when an SE key is set.

use std::sync::Arc;

use async_trait::async_trait;
use schema::{CType, CollectionVersion, EncryptedIndexDescription, FieldDescription, FieldKind};
use serde_json::Value as JsonValue;

use crate::access_hooks::{ReadRequest, ReadValidator};
use crate::executor::{QueryExecutor, QueryRequest};
use crate::runner::{QueryRunner, SeQueryTransport};
use crate::test_utils::MockFetcher;

struct OneDoc;

#[async_trait]
impl SeQueryTransport for OneDoc {
    async fn query_doc_ids(
        &self,
        collection_id: &str,
        conditions: Vec<(String, JsonValue)>,
    ) -> crate::Result<Vec<String>> {
        self.query_doc_ids_message(collection_id, conditions)
            .await
            .map_err(crate::error::QueryError::execution)
    }
}
impl OneDoc {
    async fn query_doc_ids_message(
        &self,
        _: &str,
        _: Vec<(String, JsonValue)>,
    ) -> std::result::Result<Vec<String>, String> {
        Ok(vec!["bae-user".into()])
    }
}

fn users() -> CollectionVersion {
    let mut users = CollectionVersion::new(
        "User",
        "v1",
        "coll-user",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "age", FieldKind::int(), CType::LwwRegister),
        ],
    );
    users.encrypted_indexes = vec![EncryptedIndexDescription::new("age")];
    users
}

const QUERY: &str = r#"query { encrypted_User(filter: {age: {_eq: 21}}) { docIDs } }"#;

#[test]
fn encrypted_query_without_searchable_encryption_is_unknown_field() {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), vec![users()]);
        let response = runner.execute(QueryRequest::new(QUERY)).await;
        let messages: Vec<&str> = response.errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Cannot query field \"encrypted_User\" on type \"Query\"."]
        );
    })
    .unwrap()
}

#[test]
fn explaining_an_encrypted_query_without_searchable_encryption_is_unknown_field() {
    workers::block_on(async {
        let runner = QueryRunner::new(MockFetcher::new(), vec![users()]);
        let explain = r#"query @explain { encrypted_User(filter: {age: {_eq: 21}}) { docIDs } }"#;
        let response = runner.execute(QueryRequest::new(explain)).await;
        let messages: Vec<&str> = response.errors.iter().map(|e| e.message.as_str()).collect();
        assert_eq!(
            messages,
            ["Cannot query field \"encrypted_User\" on type \"Query\"."]
        );
    })
    .unwrap()
}

#[test]
fn encrypted_query_with_searchable_encryption_asks_the_transport() {
    workers::block_on(async {
        let runner =
            QueryRunner::new(MockFetcher::new(), vec![users()]).with_se_transport(Arc::new(OneDoc));
        let response = runner.execute(QueryRequest::new(QUERY)).await;
        assert!(!response.has_errors(), "{:?}", response.errors);
        assert_eq!(
            response.data,
            Some(serde_json::json!({ "encrypted_User": [{ "docIDs": ["bae-user"] }] }))
        );
    })
    .unwrap()
}

const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const BOB: &str = "did:key:z6MkfDbWgu6PsKjEzQqNN2qS4o9J9JrA4bAr4wVHy29zPUWg";
/// A third caller, granted nothing unless a test grants it.
const CAROL: &str = "did:key:z6MkiTBz1ymuepAQ4HEHYSF1H8quG5GLVVQR3djdX3mDooWp";
const OPEN: &str = "bae-11111111-1111-4111-8111-111111111111";
const HIDDEN: &str = "bae-0f8fad5b-d9cb-469f-a165-70867728950e";

/// A replicator that answers with the texts it is given.
struct Answering(Vec<String>);

#[async_trait]
impl SeQueryTransport for Answering {
    async fn query_doc_ids(
        &self,
        _: &str,
        _: Vec<(String, JsonValue)>,
    ) -> crate::Result<Vec<String>> {
        Ok(self.0.clone())
    }
}

fn protected() -> CollectionVersion {
    let mut users = users();
    users.policy = Some(schema::PolicyDescription::new("policy", "users"));
    users
}

async fn search(runner: &QueryRunner, caller: &str) -> crate::QueryResponse {
    let identity = Some(identity::Did::new(caller).unwrap());
    runner
        .execute(QueryRequest::new(QUERY).with_identity(identity))
        .await
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.search")]
fn an_old_doc_id_in_a_search_result_is_decided_as_its_document() {
    const OLD: &str = "bae-22222222-2222-5222-8222-222222222222";
    workers::block_on(async {
        let acp = acp::LocalDocumentACP::new(Arc::new(acp::MemoryAcpStore::new()));
        let alice = identity::Did::new(ALICE).unwrap();
        acp::DocumentACP::register_doc_object(&acp, &alice, "policy", "users", HIDDEN, &[])
            .await
            .unwrap();
        let fetcher = MockFetcher::new();
        fetcher.keep_alias(OLD, HIDDEN);
        // A replicator that did not migrate the document still names it by
        // its old DocID.
        let answers = vec![OPEN.to_owned(), OLD.to_owned(), HIDDEN.to_owned()];
        let runner = QueryRunner::new(fetcher, vec![protected()])
            .with_se_transport(Arc::new(Answering(answers)))
            .with_acp(Arc::new(acp));

        for (caller, found) in [(BOB, vec![OPEN]), (ALICE, vec![OPEN, HIDDEN])] {
            let response = search(&runner, caller).await;
            assert!(!response.has_errors(), "{:?}", response.errors);
            assert_eq!(
                response.data,
                Some(serde_json::json!({ "encrypted_User": [{ "docIDs": found }] })),
                "{caller}"
            );
        }
    })
    .unwrap()
}

/// An older DocID [`HIDDEN`] is kept under.
const BEFORE: &str = "bae-33333333-3333-5333-8333-333333333333";

/// What `caller` finds when a replicator names `answers`.
async fn found(runner: &QueryRunner, caller: &str) -> JsonValue {
    let response = search(runner, caller).await;
    assert!(!response.has_errors(), "{:?}", response.errors);
    response.data.unwrap()["encrypted_User"][0]["docIDs"].clone()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.search")]
fn a_granted_reader_finds_the_document_an_old_doc_id_in_a_result_names() {
    workers::block_on(async {
        let acp = acp::LocalDocumentACP::new(Arc::new(acp::MemoryAcpStore::new()));
        let alice = identity::Did::new(ALICE).unwrap();
        let bob = identity::Did::new(BOB).unwrap();
        acp::DocumentACP::register_doc_object(&acp, &alice, "policy", "users", HIDDEN, &[])
            .await
            .unwrap();
        acp::DocumentACP::add_actor_relationship(
            &acp,
            &alice,
            &bob,
            "policy",
            "users",
            HIDDEN,
            "reader",
            &[],
        )
        .await
        .unwrap();
        let fetcher = MockFetcher::new();
        fetcher.keep_alias(BEFORE, HIDDEN);
        let runner = QueryRunner::new(fetcher, vec![protected()])
            .with_se_transport(Arc::new(Answering(vec![
                OPEN.to_owned(),
                BEFORE.to_owned(),
            ])))
            .with_acp(Arc::new(acp));

        assert_eq!(found(&runner, BOB).await, serde_json::json!([OPEN, HIDDEN]));
        assert_eq!(found(&runner, CAROL).await, serde_json::json!([OPEN]));
    })
    .unwrap()
}

/// A read check that shows [`HIDDEN`] to [`ALICE`] only.
struct AliceReadsHidden;

#[async_trait]
impl ReadValidator for AliceReadsHidden {
    fn governs(&self, _: &CollectionVersion) -> bool {
        true
    }

    async fn may_read(&self, request: &ReadRequest<'_>) -> crate::Result<bool> {
        let alice = request
            .identity
            .is_some_and(|identity| identity.as_str() == ALICE);
        Ok(request.doc_id != HIDDEN || alice)
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.search")]
fn a_read_check_alone_decides_an_old_doc_id_in_a_result_as_its_document() {
    workers::block_on(async {
        let fetcher = MockFetcher::new();
        fetcher.keep_alias(BEFORE, HIDDEN);
        // No policy: the application's read check is all that decides.
        let runner = QueryRunner::new(fetcher, vec![users()])
            .with_se_transport(Arc::new(Answering(vec![
                OPEN.to_owned(),
                BEFORE.to_owned(),
            ])))
            .with_read_validator(Arc::new(AliceReadsHidden));

        assert_eq!(found(&runner, BOB).await, serde_json::json!([OPEN]));
        assert_eq!(
            found(&runner, ALICE).await,
            serde_json::json!([OPEN, HIDDEN])
        );
    })
    .unwrap()
}
