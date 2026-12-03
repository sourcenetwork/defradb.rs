//! What an AddView that gives up undoes at an external provider: the objects
//! it registered and no other, and nothing while its commit may have landed.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::DocumentACP;
use async_trait::async_trait;
use db::{DbTransactionRegistry, DB};
use defra_core::RequestContext;
use storage::corekv::{
    private::Sealed, RetryAttempt, RetryAttemptError, RetryAttemptValue, RetryOptions, Store, Txn,
};
use storage::RegolithStore;

use super::external_registration::{alice, gate, node, RemoteAcp};

const TWO_VIEWS: &str = r#"
    type FirstView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
    type SecondView @branchable @policy(id: "remote-policy", resource: "users") { name: String }
"#;

const ONE_VIEW: &str =
    r#"type UserView @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

/// Not materialized, so it claims no refresh action a twin would wait on.
const LIVE_VIEW: &str = r#"type UserView @materialized(if: false) @branchable @policy(id: "remote-policy", resource: "users") { name: String }"#;

fn as_alice() -> RequestContext {
    RequestContext::default().with_identity(Some(alice().to_string()))
}

async fn add_view(
    registry: &DbTransactionRegistry<impl Store + 'static>,
    sdl: &str,
) -> Result<Vec<schema::CollectionVersion>, db::ViewError> {
    registry
        .add_view(&as_alice(), "Users { name }", sdl, None, Default::default())
        .await
}

/// The collection IDs `sdl`'s views get, read from a node of their own.
async fn view_ids(sdl: &str) -> Vec<String> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let remote = RemoteAcp::new();
    let node = node(store.clone(), gate(&remote, store), true).await;
    add_view(&node.registry, sdl)
        .await
        .unwrap()
        .into_iter()
        .map(|view| view.collection_id)
        .collect()
}

/// A provider that registers the first view and refuses the second leaves
/// nothing registered once the AddView fails.
#[test]
fn a_view_list_refused_part_way_undoes_the_registrations_before_it() {
    workers::block_on(async {
        let ids = view_ids(TWO_VIEWS).await;
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        remote.refuse_object(&ids[1]);
        let node = node(store.clone(), gate(&remote, store), true).await;

        let error = add_view(&node.registry, TWO_VIEWS).await.unwrap_err();

        assert!(error.to_string().contains("refuses"), "{error}");
        assert_eq!(
            remote.owner(&ids[0]),
            None,
            "the first view's object stayed registered"
        );
        assert_eq!(remote.registered_objects(), 0);
        assert!(node.db.get_collection("FirstView").unwrap().is_none());
    })
    .unwrap();
}

/// A twin AddView of a live view from the same creator that commits while this one waits
/// on its registration adopts the object this one registered: when this one
/// then fails on the twin's definition, the object stays the twin's.
#[test]
fn a_losing_add_view_keeps_the_object_its_committed_twin_uses() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let remote = RemoteAcp::new();
        let node = node(store.clone(), gate(&remote, store), true).await;
        let twin = Arc::clone(&node.registry);
        let ran = Arc::new(AtomicBool::new(false));
        let twin_ran = Arc::clone(&ran);
        remote.on_registration(Arc::new(move || {
            if twin_ran.swap(true, Ordering::SeqCst) {
                return;
            }
            let twin = Arc::clone(&twin);
            std::thread::spawn(move || {
                workers::block_on(async move { add_view(&twin, LIVE_VIEW).await.unwrap() })
                    .unwrap();
            })
            .join()
            .unwrap();
        }));

        let first = add_view(&node.registry, LIVE_VIEW).await;

        assert!(ran.load(Ordering::SeqCst), "the twin never ran");
        let view = node
            .db
            .get_collection("UserView")
            .unwrap()
            .expect("the twin's view");
        assert_eq!(
            remote.owner(&view.schema().collection_id),
            Some(alice()),
            "the committed view lost its registration (first AddView: {:?})",
            first.map(|_| ())
        );
    })
    .unwrap();
}

/// A store whose next retried transaction, once armed, commits and then
/// answers that its commit may not have landed.
struct LostCommitAnswer {
    inner: RegolithStore,
    armed: AtomicBool,
}

impl Sealed for LostCommitAnswer {}

#[async_trait]
impl Store for LostCommitAnswer {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> storage::corekv::Result<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        let value = self.inner.transact_retry(options, attempt).await?;
        if self.armed.swap(false, Ordering::SeqCst) {
            return Err(RetryAttemptError::Storage(
                storage::Error::CommitIndeterminate(Box::new(storage::Error::Other(
                    "the commit's answer was lost".into(),
                ))),
            ));
        }
        Ok(value)
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

/// An AddView whose commit landed but whose answer was lost keeps the ACP
/// object its committed view depends on, and fails no refresh action.
#[test]
fn an_add_view_whose_commit_is_unknown_keeps_its_registration() {
    workers::block_on(async {
        let store = Arc::new(LostCommitAnswer {
            inner: RegolithStore::in_memory().unwrap(),
            armed: AtomicBool::new(false),
        });
        let remote = RemoteAcp::new();
        let acp: Arc<dyn DocumentACP> =
            Arc::new(acp::ExternalDocumentAcp::new(remote.clone(), store.clone()));
        let db = Arc::new(DB::open_from_arc(store.clone()).await.unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @policy(id: "remote-policy", resource: "users") { name: String }"#,
        )
        .await
        .unwrap();
        db.set_document_acp(acp);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let arm = Arc::clone(&store);
        remote.on_registration(Arc::new(move || arm.armed.store(true, Ordering::SeqCst)));

        let error = add_view(&registry, ONE_VIEW).await.unwrap_err();

        assert!(error.to_string().contains("answer was lost"), "{error}");
        let view = db
            .get_collection("UserView")
            .unwrap()
            .expect("the commit landed");
        assert_eq!(
            remote.owner(&view.schema().collection_id),
            Some(alice()),
            "a view whose commit may have landed lost its registration"
        );
        assert_eq!(
            db.list_actions().await.unwrap(),
            Vec::new(),
            "a view whose commit may have landed had its refresh action failed"
        );
    })
    .unwrap();
}
