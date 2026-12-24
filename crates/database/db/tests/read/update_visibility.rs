//! Who is shown a row of the update journal: a deleted or purged document of
//! a policy-backed collection is shown to nobody, and access is decided in
//! the transaction that read the page.

mod arrivals;
mod decisions;
mod transaction_fetcher;

use std::sync::Arc;

use acp::DocumentACP;
use db::{
    AutoCommitMutator, DbCollectionProvider, DbTransactionRegistry, LensedAutoCommitFetcher, DB,
};
use identity::Did;
use query::{QueryExecutor, QueryRequest, QueryRunner};
use serde_json::Value;
use storage::RegolithStore;

const POLICY_USERS_SDL: &str =
    r#"type Users @policy(id: "update-policy", resource: "users") { name: String }"#;
const UPDATES: &str =
    r#"{ _documentUpdates(collection: "Users") { head next entries { cursor docID cid } } }"#;

fn owner() -> Did {
    Did::new("did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK").unwrap()
}

fn stranger() -> Did {
    Did::new("did:key:z6MknSLrJoTcukLrE435hVNQT4JUhbvWLX4kUzqkEStBU8Vi").unwrap()
}

/// How a request reaches the journal: on a read transaction of its own, as a
/// node serves it, or through the auto-committing fetcher alone.
#[derive(Clone, Copy, Debug)]
enum Path {
    Registry,
    AutoCommit,
}

struct Node {
    db: Arc<DB<RegolithStore>>,
    acp: Arc<dyn DocumentACP>,
}

impl Node {
    /// A store whose document ACP is the node's own local one, kept in the
    /// store, so a purge unregisters its document in the purge transaction.
    async fn new(policy: bool) -> Self {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        let sdl = if policy {
            POLICY_USERS_SDL
        } else {
            "type Users { name: String }"
        };
        db.add_collection(&defra_core::RequestContext::ambient(), sdl)
            .await
            .unwrap();
        let acp: Arc<dyn DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(Arc::new(
            acp::PersistentZanzibarStore::from_store(store),
        )));
        db.set_document_acp(acp.clone());
        Self { db, acp }
    }

    fn runner(&self, path: Path, acp: Arc<dyn DocumentACP>) -> Box<dyn QueryExecutor> {
        let fetcher = LensedAutoCommitFetcher::new(self.db.clone());
        let provider = DbCollectionProvider::new_arc(self.db.clone());
        let mutator = Arc::new(AutoCommitMutator::new(self.db.clone()));
        match path {
            Path::Registry => Box::new(
                QueryRunner::with_arc_registry_and_provider(
                    fetcher,
                    provider,
                    Arc::new(DbTransactionRegistry::new(self.db.clone())),
                )
                .with_mutator(mutator)
                .with_acp(acp),
            ),
            Path::AutoCommit => Box::new(
                QueryRunner::with_provider(fetcher, provider)
                    .with_mutator(mutator)
                    .with_acp(acp),
            ),
        }
    }

    async fn run(&self, path: Path, query: &str, identity: Option<Did>) -> Value {
        run(
            self.runner(path, self.acp.clone()).as_ref(),
            query,
            identity,
        )
        .await
    }

    /// A document its owner created as `name` and then updated once: one
    /// journal row.
    async fn updated_document(&self, name: &str) -> String {
        let created = self
            .run(
                Path::Registry,
                &format!(r#"mutation {{ add_Users(input: {{name: "{name}"}}) {{ _docID }} }}"#),
                Some(owner()),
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
            Some(owner()),
        )
        .await;
    }

    async fn delete(&self, id: &str) {
        let deleted = self
            .run(
                Path::Registry,
                &format!(r#"mutation {{ delete_Users(docID: "{id}") {{ _docID }} }}"#),
                Some(owner()),
            )
            .await;
        assert_eq!(deleted["delete_Users"][0]["_docID"], id);
    }

    /// The journal page as `identity` reads it: its `next`, and the document
    /// of each entry.
    async fn page(&self, path: Path, identity: Option<Did>) -> (Value, Vec<String>) {
        let data = self.run(path, UPDATES, identity).await;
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

async fn run(runner: &dyn QueryExecutor, query: &str, identity: Option<Did>) -> Value {
    let mut request = QueryRequest::new(query);
    request.identity = identity;
    let response = runner.execute(request).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    response.data.unwrap()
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

/// A page in a writing transaction that showed a document, then an unrelated
/// write in it; the document is deleted (`purge` false) or purged outside the
/// transaction before it commits. The commit's result.
async fn commit_after_removing_a_paged_document(purge: bool) -> query::Result<()> {
    let node = Node::new(true).await;
    let id = node.updated_document("removed").await;
    let runner = node.runner(Path::Registry, node.acp.clone());
    let writing = runner.begin_txn(false).await.unwrap();
    let mut page = QueryRequest::new(UPDATES);
    page.identity = Some(owner());
    let response = runner.execute_in_txn(page, &writing).await;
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

    let mut write =
        QueryRequest::new(r#"mutation { add_Users(input: {name: "unrelated"}) { _docID } }"#);
    write.identity = Some(owner());
    let response = runner.execute_in_txn(write, &writing).await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    runner.commit_txn(&writing).await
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
