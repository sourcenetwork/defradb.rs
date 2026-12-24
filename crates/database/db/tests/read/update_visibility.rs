//! Who is shown a row of the update journal: a deleted or purged document of
//! a policy-backed collection is shown to nobody, and access is decided in
//! the transaction that read the page. The policy is published and its log
//! judged ([`crate::common::logged`]).

mod arrivals;
mod decisions;
mod transaction_fetcher;

use std::sync::atomic::Ordering;
use std::sync::Arc;

use acp::DocumentACP;
use db::DB;
use query::{QueryExecutor, QueryRequest};
use serde_json::Value;
use storage::RegolithStore;

use crate::common::logged::{self, request, Logged, Path, OWNER, READERS, STRANGER};

const POLICY_USERS_SDL: &str =
    r#"type Users @policy(id: "{policy}", resource: "doc") { name: String }"#;
const UPDATES: &str =
    r#"{ _documentUpdates(collection: "Users") { head next entries { cursor docID cid } } }"#;

fn owner() -> identity::Did {
    logged::did(OWNER)
}

struct Node {
    db: Arc<DB<RegolithStore>>,
    acp: Arc<dyn DocumentACP>,
    /// The policy's ID, when `Users` has one.
    policy: Option<String>,
}

impl Node {
    /// A node whose `Users` is under a published policy its owner's key
    /// signed, or under none.
    async fn new(policy: bool) -> Self {
        if policy {
            let logged = Logged::new(READERS, POLICY_USERS_SDL).await;
            return Self {
                db: logged.db,
                acp: logged.acp,
                policy: Some(logged.policy),
            };
        }
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(
            &defra_core::RequestContext::ambient(),
            "type Users { name: String }",
        )
        .await
        .unwrap();
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        )));
        db.set_document_acp(acp.clone());
        Self {
            db,
            acp,
            policy: None,
        }
    }

    fn runner(&self, path: Path, acp: Arc<dyn DocumentACP>) -> Box<dyn QueryExecutor> {
        logged::runner(&self.db, path, acp)
    }

    async fn run(&self, path: Path, query: &str, byte: Option<u8>) -> Value {
        run(self.runner(path, self.acp.clone()).as_ref(), query, byte).await
    }

    /// A document its owner created as `name` and then updated once: one
    /// journal row.
    async fn updated_document(&self, name: &str) -> String {
        let created = self
            .run(
                Path::Registry,
                &format!(r#"mutation {{ add_Users(input: {{name: "{name}"}}) {{ _docID }} }}"#),
                Some(OWNER),
            )
            .await;
        let id = created["add_Users"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();
        self.update(&id, &format!("{name}, updated")).await;
        id
    }

    async fn update(&self, id: &str, name: &str) {
        self.run(
            Path::Registry,
            &format!(
                r#"mutation {{ update_Users(docID: "{id}", input: {{name: "{name}"}}) {{ _docID }} }}"#
            ),
            Some(OWNER),
        )
        .await;
    }

    async fn delete(&self, id: &str) {
        let deleted = self
            .run(
                Path::Registry,
                &format!(r#"mutation {{ delete_Users(docID: "{id}") {{ _docID }} }}"#),
                Some(OWNER),
            )
            .await;
        assert_eq!(deleted["delete_Users"][0]["_docID"], id);
    }

    /// Whether the log names the document `id` (its create counts).
    async fn registered(&self, id: &str) -> bool {
        self.acp
            .is_doc_registered(self.policy.as_deref().unwrap(), "doc", id)
            .await
            .unwrap()
    }

    /// The journal page as the holder of key `byte` reads it: its `next`,
    /// and the document of each entry.
    async fn page(&self, path: Path, byte: Option<u8>) -> (Value, Vec<String>) {
        let data = self.run(path, UPDATES, byte).await;
        shown(&data)
    }
}

fn shown(data: &Value) -> (Value, Vec<String>) {
    let page = &data["_documentUpdates"];
    (
        page["next"].clone(),
        page["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|entry| entry["docID"].as_str().unwrap().to_string())
            .collect(),
    )
}

async fn run(runner: &dyn QueryExecutor, query: &str, byte: Option<u8>) -> Value {
    logged::data(query, runner.execute(request(query, byte)).await)
}

#[test]
fn a_deleted_private_documents_updates_are_shown_to_nobody() {
    workers::block_on(async {
        for path in [Path::Registry, Path::AutoCommit] {
            let node = Node::new(true).await;
            let id = node.updated_document("removed").await;
            let kept = node.updated_document("kept").await;

            let (next, entries) = node.page(path, Some(OWNER)).await;
            assert_eq!(next, "2", "{path:?}");
            assert_eq!(entries, [id.clone(), kept.clone()], "{path:?}");
            for reader in [None, Some(STRANGER)] {
                let (next, entries) = node.page(path, reader).await;
                assert_eq!(next, "2", "{path:?}");
                assert!(entries.is_empty(), "{path:?}: private while it lives");
            }

            node.delete(&id).await;
            assert!(
                node.registered(&id).await,
                "the delete keeps the document's create, which still decides its history"
            );
            for reader in [None, Some(STRANGER)] {
                let (next, entries) = node.page(path, reader).await;
                assert_eq!(next, "2", "{path:?}: a hidden row still advances the page");
                assert!(entries.is_empty(), "{path:?} as {reader:?}");
            }
            let (_, entries) = node.page(path, Some(OWNER)).await;
            assert_eq!(entries, [kept], "{path:?}: only the deleted document goes");
        }
    })
    .unwrap();
}

#[test]
fn a_purged_private_documents_updates_are_shown_to_nobody() {
    workers::block_on(async {
        for (path, delete_first) in [
            (Path::Registry, true),
            (Path::Registry, false),
            (Path::AutoCommit, true),
            (Path::AutoCommit, false),
        ] {
            let node = Node::new(true).await;
            let id = node.updated_document("removed").await;
            let kept = node.updated_document("kept").await;
            if delete_first {
                node.delete(&id).await;
            }
            let purged = node
                .db
                .purge_by_doc_ids("Users", &[id.parse::<document::DocID>().unwrap()], None)
                .await
                .unwrap();
            assert_eq!(purged, 1);
            let case = format!("{path:?}, deleted first: {delete_first}");
            for reader in [None, Some(STRANGER)] {
                let (next, entries) = node.page(path, reader).await;
                assert_eq!(next, "2", "{case}");
                assert!(entries.is_empty(), "{case}, as {reader:?}");
            }
            let (_, entries) = node.page(path, Some(OWNER)).await;
            assert_eq!(entries, [kept], "{case}");
        }
    })
    .unwrap();
}

#[test]
fn a_collection_without_a_policy_still_lists_a_deleted_documents_updates() {
    workers::block_on(async {
        for path in [Path::Registry, Path::AutoCommit] {
            let node = Node::new(false).await;
            let id = node.updated_document("removed").await;
            node.delete(&id).await;
            let (next, entries) = node.page(path, None).await;
            assert_eq!(next, "1", "{path:?}");
            assert_eq!(entries, [id], "{path:?}");
        }
    })
    .unwrap();
}

#[test]
fn one_page_decides_each_document_once() {
    workers::block_on(async {
        let node = Node::new(true).await;
        let id = node.updated_document("one").await;
        for name in ["third", "fourth"] {
            node.update(&id, name).await;
        }
        // A request's own read transaction binds the provider, and the page
        // binds it to that same transaction again.
        for (path, bindings) in [(Path::Registry, 2), (Path::AutoCommit, 1)] {
            let counting = Arc::new(decisions::Decisions::new(node.acp.clone()));
            let data = run(
                node.runner(path, counting.clone()).as_ref(),
                UPDATES,
                Some(OWNER),
            )
            .await;
            assert_eq!(shown(&data).1.len(), 3, "{path:?}");
            assert_eq!(counting.bound.load(Ordering::SeqCst), bindings, "{path:?}");
            assert_eq!(counting.checks.load(Ordering::SeqCst), 1, "{path:?}");
        }
    })
    .unwrap();
}

#[test]
fn a_page_in_a_transaction_decides_at_that_transactions_snapshot() {
    workers::block_on(async {
        let node = Node::new(true).await;
        let id = node.updated_document("removed").await;
        let runner = node.runner(Path::Registry, node.acp.clone());
        let before_delete = runner.begin_txn(true).await.unwrap();
        node.delete(&id).await;

        for (reader, expected) in [
            (Some(OWNER), vec![id.clone()]),
            (Some(STRANGER), vec![]),
            (None, vec![]),
        ] {
            // The transaction is nobody's, so each reader names itself only.
            let mut page = QueryRequest::new(UPDATES);
            page.identity = reader.map(logged::did);
            let response = runner.execute_in_txn(page, &before_delete).await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            assert_eq!(
                shown(&response.data.unwrap()).1,
                expected,
                "as {reader:?}: the row and its access are both read before the delete"
            );
        }
        runner.discard_txn(&before_delete).await.unwrap();
        assert!(node.page(Path::Registry, Some(OWNER)).await.1.is_empty());
    })
    .unwrap();
}

#[test]
fn a_delete_during_the_page_hides_the_row_from_a_provider_outside_its_transaction() {
    workers::block_on(async {
        for path in [Path::Registry, Path::AutoCommit] {
            let node = Node::new(true).await;
            let removed = node.updated_document("removed").await;
            let kept = node.updated_document("kept").await;
            for id in [&removed, &kept] {
                assert!(node.registered(id).await);
            }
            let racing: Arc<dyn DocumentACP> = Arc::new(decisions::DeletesMidPage::new(
                node.acp.clone(),
                node.db.clone(),
                removed.clone(),
            ));

            let data = run(node.runner(path, racing).as_ref(), UPDATES, None).await;
            let (next, entries) = shown(&data);
            assert_eq!(next, "2", "{path:?}");
            assert!(
                entries.is_empty(),
                "{path:?}: deleted after the page began, shown to nobody: {entries:?}"
            );
            let (_, entries) = node.page(path, Some(OWNER)).await;
            assert_eq!(entries, [kept], "{path:?}");
        }
    })
    .unwrap();
}

/// A page in a writing transaction that showed a document, then an unrelated
/// write in it; the document is deleted (`purge` false) or purged outside the
/// transaction before it commits. The commit's result.
async fn commit_after_removing_a_paged_document(purge: bool) -> query::Result<()> {
    let node = Node::new(true).await;
    let id = node.updated_document("removed").await;
    let runner = node.runner(Path::Registry, node.acp.clone());
    // The owner's transaction: its own requests find it, and sign its writes.
    let writing = runner
        .begin_txn_as(&logged::signed_by(OWNER), false)
        .await
        .unwrap();
    let response = runner
        .execute_in_txn(request(UPDATES, Some(OWNER)), &writing)
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    assert_eq!(shown(&response.data.unwrap()).1, std::slice::from_ref(&id));

    if purge {
        let purged = node
            .db
            .purge_by_doc_ids("Users", &[id.parse::<document::DocID>().unwrap()], None)
            .await
            .unwrap();
        assert_eq!(purged, 1);
    } else {
        node.delete(&id).await;
    }

    let write = request(
        r#"mutation { add_Users(input: {name: "unrelated"}) { _docID } }"#,
        Some(OWNER),
    );
    let response = runner.execute_in_txn(write, &writing).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    runner
        .commit_txn_as(&logged::signed_by(OWNER), &writing)
        .await
}

#[test]
fn a_page_in_a_writing_transaction_does_not_fail_it_when_its_document_is_deleted() {
    workers::block_on(async {
        commit_after_removing_a_paged_document(false).await.expect(
            "the page decided nothing the transaction wrote, and the delete kept its object",
        );
    })
    .unwrap();
}

#[test]
fn a_page_in_a_writing_transaction_does_not_fail_it_when_its_documents_object_is_purged() {
    workers::block_on(async {
        let committed = commit_after_removing_a_paged_document(true).await;
        committed.expect("the page's access read decides nothing the transaction writes");
    })
    .unwrap();
}

#[test]
fn a_transaction_fetcher_pages_for_a_provider_outside_its_transaction() {
    use query::fetcher::{DocFetcher, DocumentReader, DocumentUpdateOptions};
    workers::block_on(async {
        let node = Node::new(true).await;
        let kept = node.updated_document("kept").await;
        let outside = decisions::DeletesMidPage::outside(node.acp.clone(), node.db.clone());

        let page = db::DbDocFetcher::new(node.db.new_txn(true).await.unwrap())
            .get_document_updates(
                &DocumentUpdateOptions {
                    collection: "Users".into(),
                    after: 0,
                    limit: 10,
                },
                &DocumentReader {
                    context: &defra_core::RequestContext::default(),
                    acp: &outside,
                    identity: &acp::Identity::Authenticated(owner()),
                },
            )
            .await;
        let docs: Vec<String> = page
            .expect("a page its owner may read")
            .entries
            .into_iter()
            .map(|entry| entry.doc_id)
            .collect();
        assert_eq!(docs, [kept]);
    })
    .unwrap();
}
