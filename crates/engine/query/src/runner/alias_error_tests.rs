//! A caller that names a document by an old DocID is not told its new one by
//! the error of a failed access check, or of a write a validator refuses.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::{DocumentACP, DocumentPermission, Identity};
use async_trait::async_trait;
use document::DocID;
use identity::Did;
use schema::{CType, CollectionVersion, FieldDescription, FieldKind, PolicyDescription};

use super::context_tests::ContextMutator;
use crate::access_hooks::{WriteRequest, WriteValidator};
use crate::error::QueryError;
use crate::executor::{QueryExecutor, QueryRequest, QueryResponse};
use crate::runner::QueryRunner;
use crate::test_utils::{doc_from_json, MockFetcher};

const OLD: &str = "bae-old";
const STORED: &str = "bafy-stored";
const PRUNED: &str = "bafy-pruned";
const BOOK: &str = "bafy-book";

/// An access provider that fails the checks of one permission while it is down.
struct Provider {
    failing: DocumentPermission,
    down: Arc<AtomicBool>,
    /// Whether its checks join the transaction, so an attempt asks again
    /// instead of reusing what preparation was answered.
    transactional: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl DocumentACP for Provider {
    fn supports_transactions(&self) -> bool {
        self.transactional
    }

    async fn check_doc_access(
        &self,
        _identity: &Identity,
        permission: DocumentPermission,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        if permission == self.failing && self.down.load(Ordering::SeqCst) {
            return Err(acp::Error::ProviderUnavailable(
                "the provider is down".to_owned(),
            ));
        }
        Ok(true)
    }

    async fn is_doc_registered(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<bool> {
        Ok(true)
    }

    async fn register_doc_object(
        &self,
        _identity: &Did,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
        _relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        Ok(())
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy_id: &str,
        _collection_id: &str,
        _doc_id: &str,
        _relation: &str,
        _managing_relations: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        _policy_id: &str,
        _resource_name: &str,
        _doc_id: &str,
    ) -> acp::Result<()> {
        Ok(())
    }
}

/// A runner over one protected document kept under the returned DocID, with
/// `OLD` as its alias, and an unprotected book whose `author` stores `OLD`.
fn runner(provider: Provider, stored: bool) -> (QueryRunner, String) {
    let mut users = CollectionVersion::new(
        "User",
        "v1",
        "coll-user",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new("2", "name", FieldKind::string(), CType::LwwRegister),
        ],
    );
    users.policy = Some(PolicyDescription::new("policy", "users"));
    let books = CollectionVersion::new(
        "Book",
        "v1",
        "coll-book",
        vec![
            FieldDescription::new("1", "_docID", FieldKind::doc_id(), CType::LwwRegister),
            FieldDescription::new(
                "2",
                "author",
                FieldKind::named("User", false),
                CType::LwwRegister,
            ),
            FieldDescription::new("3", "_authorID", FieldKind::doc_id(), CType::LwwRegister),
        ],
    );
    let mut doc = doc_from_json(r#"{"name":"before"}"#);
    doc.set_id(DocID::new_v0_from_seed("aliased"));
    let doc_id = doc.id().unwrap().to_string();
    let mut book = doc_from_json(&format!(r#"{{"_authorID":"{OLD}"}}"#));
    book.set_id(DocID::new_v0_from_seed("book"));
    let fetcher = MockFetcher::new();
    fetcher.keep_alias(OLD, &doc_id);
    fetcher.keep_commit(if stored { STORED } else { PRUNED }, &doc_id);
    fetcher.keep_commit(BOOK, &book.id().unwrap().to_string());
    fetcher.add_doc("Book", book);
    if stored {
        fetcher.add_doc("User", doc);
    }
    let runner = QueryRunner::new(fetcher, vec![users, books])
        .with_mutator(Arc::new(ContextMutator::default()))
        .with_acp(Arc::new(provider));
    (runner, doc_id)
}

fn assert_names_only_the_old_doc_id(response: &QueryResponse, check: &str, doc_id: &str) {
    let errors = format!("{:?}", response.errors);
    let expected = format!("ACP {check} permission check failed for document '{OLD}'");
    assert!(errors.contains(&expected), "{errors}");
    assert!(!errors.contains(doc_id), "{errors}");
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
fn a_failed_write_check_names_the_old_doc_id_the_caller_gave() {
    workers::block_on(async {
        use DocumentPermission::{Delete, Read, Update};
        let update = format!(
            r#"mutation {{ update_User(docID: "{OLD}", input: {{name: "after"}}) {{ _docID }} }}"#
        );
        let delete = format!(r#"mutation {{ delete_User(docID: "{OLD}") {{ _docID }} }}"#);
        for (failing, check, mutation) in [
            (Read, "read", &update),
            (Read, "read", &delete),
            (Update, "update", &update),
            (Delete, "delete", &delete),
        ] {
            // A provider that is down from the start fails preparation. One
            // that joins the transaction and goes down after preparation
            // fails the attempt.
            for transactional in [false, true] {
                let down = Arc::new(AtomicBool::new(!transactional));
                let (runner, doc_id) = runner(
                    Provider {
                        failing,
                        down: Arc::clone(&down),
                        transactional,
                    },
                    true,
                );
                let request = QueryRequest::new(mutation.as_str());
                let response = if transactional {
                    let prepared = runner.prepare_request(&request).await.unwrap();
                    assert!(prepared.is_some());
                    down.store(true, Ordering::SeqCst);
                    runner.execute_prepared(request, prepared).await
                } else {
                    runner.execute(request).await
                };
                assert_names_only_the_old_doc_id(&response, check, &doc_id);
            }
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.read")]
fn a_failed_check_of_a_read_at_a_commit_names_the_old_doc_id_the_caller_gave() {
    workers::block_on(async {
        for (stored, cid) in [(true, STORED), (false, PRUNED)] {
            let (runner, doc_id) = runner(
                Provider {
                    failing: DocumentPermission::Read,
                    down: Arc::new(AtomicBool::new(true)),
                    transactional: false,
                },
                stored,
            );
            let response = runner
                .execute(QueryRequest::new(format!(
                    r#"query {{ User(cid: "{cid}", docID: "{OLD}") {{ name }} }}"#
                )))
                .await;
            assert_names_only_the_old_doc_id(&response, "read", &doc_id);
        }
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.read")]
fn a_failed_check_of_a_related_read_at_a_commit_names_the_old_doc_id_stored() {
    workers::block_on(async {
        let (runner, doc_id) = runner(
            Provider {
                failing: DocumentPermission::Read,
                down: Arc::new(AtomicBool::new(true)),
                transactional: false,
            },
            true,
        );
        let response = runner
            .execute(QueryRequest::new(format!(
                r#"query {{ Book(cid: "{BOOK}") {{ author {{ name }} }} }}"#
            )))
            .await;
        assert_names_only_the_old_doc_id(&response, "read", &doc_id);
    })
    .unwrap()
}

/// A write validator that refuses every write, naming the DocIDs it was asked
/// about.
struct Refusing;

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl WriteValidator for Refusing {
    async fn validate_write(&self, request: &WriteRequest<'_>) -> crate::Result<()> {
        Err(QueryError::execution(format!(
            "no write to {}",
            request.doc_ids.join(", ")
        )))
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.doc_id_alias.write")]
fn a_refused_write_names_the_old_doc_id_the_caller_gave() {
    workers::block_on(async {
        let update = format!(
            r#"mutation {{ update_User(docID: "{OLD}", input: {{name: "after"}}) {{ _docID }} }}"#
        );
        let delete = format!(r#"mutation {{ delete_User(docID: "{OLD}") {{ _docID }} }}"#);
        let refusal = format!("no write to {OLD}");
        for mutation in [&update, &delete] {
            let (runner, _) = runner(
                Provider {
                    failing: DocumentPermission::Read,
                    down: Arc::new(AtomicBool::new(false)),
                    transactional: false,
                },
                true,
            );
            let runner = runner.with_write_validator(Arc::new(Refusing));
            let response = runner
                .execute(QueryRequest::new(mutation.as_str()))
                .await;
            let errors: Vec<_> = response.errors.iter().map(|e| e.message.as_str()).collect();
            assert_eq!(errors, [refusal.as_str()]);

            // A transaction's statement asks its validator from the memo.
            let prepared = crate::prepared::PreparedMutations::default();
            let Err(QueryError::NeedsInput(input)) = runner
                .execute_parsed_mutations(
                    crate::parse_mutations(mutation).unwrap(),
                    Arc::clone(runner.mutator.as_ref().unwrap()),
                    None,
                    Some(runner.read_fetcher()),
                    Some(&prepared),
                )
                .await
            else {
                panic!("the statement asks for the validator's answer");
            };
            let error = runner
                .resolve_wave(&prepared.inputs, vec![input])
                .await
                .unwrap_err();
            assert_eq!(error.to_string(), refusal);
        }
    })
    .unwrap()
}
