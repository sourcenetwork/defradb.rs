//! An add's permission is decided in the transaction that creates the
//! collection, and the attempt runs again on what committed when that
//! transaction loses its commit to a grant or revoke on the node object. A
//! client cannot order the two commits, so a store wrapper commits the other
//! one between this add's read and its commit.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use acp::nac::NodePermission;
use acp::PersistentZanzibarStore;
use async_trait::async_trait;
use db::nac::NacConfig;
use db::{NacManager, DB};
use identity::Did;
use regolith::sync::OnceCell;
use storage::corekv::{
    private::Sealed, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptValue,
    RetryOptions, Store, Txn,
};
use storage::RegolithStore;

use crate::collection_owner::{did, ALICE, BOB};
use defra_core::RequestContext;

/// What another caller changes on the node object while an add is deciding.
enum Change {
    /// Grants `change` to the caller that is currently refused.
    GrantCreate(Did),
    /// Revokes `change` from the caller that is currently allowed.
    RevokeCreate(Did),
}

/// The other caller's write, run while the racing add stages its collection.
struct Script {
    db: OnceCell<std::sync::Weak<DB>>,
    nac: OnceCell<std::sync::Weak<NacManager<PersistentZanzibarStore>>>,
    change: std::sync::Mutex<Option<Change>>,
    running: AtomicBool,
}

impl Script {
    /// The change if one is waiting, taken so it lands once.
    fn take(&self) -> Option<Change> {
        self.change.lock().unwrap().take()
    }

    async fn run(&self) {
        if self.db.get().and_then(std::sync::Weak::upgrade).is_none() {
            return;
        }
        // The change reaches the store again and must not run the script.
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(nac) = self.nac.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        let owner = did(crate::collection_owner::OWNER);
        match self.take() {
            Some(Change::GrantCreate(to)) => {
                nac.add_permission_grant(&owner, &to, NodePermission::CollectionCreate)
                    .await
                    .unwrap();
            }
            Some(Change::RevokeCreate(from)) => {
                nac.remove_permission_grant(&owner, &from, NodePermission::CollectionCreate)
                    .await
                    .unwrap();
            }
            None => {}
        }
        self.running.store(false, Ordering::SeqCst);
    }
}

/// A store that runs its script while an add stages what it creates: after
/// the add read the node permission and before its commit.
struct RacingStore {
    inner: RegolithStore,
    script: Arc<Script>,
}

impl Sealed for RacingStore {}

#[async_trait]
impl Store for RacingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(&self, key: &[u8], count: u64) -> storage::Result<std::ops::Range<u64>> {
        if key == b"s/seq/document-part" {
            self.script.run().await;
        }
        self.inner.allocate(key, count).await
    }

    async fn new_txn(&self, readonly: bool) -> KvResult<Box<dyn Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: RetryOptions,
        attempt: RetryAttempt,
    ) -> std::result::Result<RetryAttemptValue, RetryAttemptError> {
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

/// A node over the racing store, its NAC manager, and the script that lands
/// another caller's change while an add stages.
struct Racing {
    db: Arc<DB>,
    nac: Arc<NacManager<PersistentZanzibarStore>>,
    script: Arc<Script>,
}

/// A node over the racing store, with its NAC manager bound to the same
/// database the wrapper writes to (a handle is another view of one database).
fn racing(config: NacConfig) -> Racing {
    let script = Arc::new(Script {
        db: OnceCell::new(),
        nac: OnceCell::new(),
        change: std::sync::Mutex::new(None),
        running: AtomicBool::new(false),
    });
    let inner = RegolithStore::in_memory().unwrap();
    let db = Arc::new(
        DB::from_arc_with_options(
            Arc::new(RacingStore {
                inner: inner.clone(),
                script: Arc::clone(&script),
            }),
            db::DbOptions::default(),
        )
        .unwrap(),
    );
    script.db.set(Arc::downgrade(&db)).unwrap();
    let nac = Arc::new(NacManager::new_bound(
        Arc::new(PersistentZanzibarStore::from_store(Arc::new(inner.clone()))),
        config,
    ));
    script.nac.set(Arc::downgrade(&nac)).unwrap();
    Racing { db, nac, script }
}

const SDL: &str = "type Widget { n: Int }";

/// A revoke of the caller's `create-collection` that commits after the add
/// read it but before the add commits fails the add's attempt, and the
/// attempt decides again on what committed: it is refused, and no collection
/// is created. Without the re-run the add commits past its revoked grant.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_revoke_that_commits_first_is_decided_again_and_refuses_the_add() {
    workers::block_on(async {
        let Racing { db, nac, script } = racing(NacConfig::new().with_enabled());
        nac.initialize(Some(&did(crate::collection_owner::OWNER)))
            .await
            .unwrap();
        nac.add_permission_grant(
            &did(crate::collection_owner::OWNER),
            &did(ALICE),
            NodePermission::CollectionCreate,
        )
        .await
        .unwrap();
        db.set_nac_manager(nac.clone());
        assert!(nac
            .check_permission(&did(ALICE), NodePermission::CollectionCreate)
            .await
            .unwrap());

        *script.change.lock().unwrap() = Some(Change::RevokeCreate(did(ALICE)));
        let error = db.add_collection(&acting(ALICE), SDL).await.unwrap_err();

        assert!(
            matches!(
                error,
                db::Error::AddCollection(db::AddCollectionError::NotAuthorized(_))
            ),
            "the re-run decides on the revoke and refuses the add: {error:?}"
        );
        assert!(
            !error.to_string().contains("transaction conflict"),
            "{error}"
        );
        assert!(
            db.get_collection("Widget").unwrap().is_none(),
            "nothing was added"
        );
    })
    .unwrap()
}

/// An add that its own check refuses never commits, so no grant that lands
/// while it runs can be missed: the attempt ends with the refusal and nothing
/// is created, even though a later decision on the same state would allow it.
/// Only a yes commits, so only a revoke between the read and the commit can
/// change a committed add's outcome, which the test above decides again.
#[test]
#[mantra_macros::req_test("defra.acp.nac_collection_scope.create")]
fn a_grant_landing_during_a_refused_add_does_not_let_it_commit() {
    workers::block_on(async {
        let Racing { db, nac, script } = racing(NacConfig::new().with_enabled());
        nac.initialize(Some(&did(crate::collection_owner::OWNER)))
            .await
            .unwrap();
        db.set_nac_manager(nac.clone());

        *script.change.lock().unwrap() = Some(Change::GrantCreate(did(BOB)));
        let error = db.add_collection(&acting(BOB), SDL).await.unwrap_err();

        assert!(
            matches!(
                error,
                db::Error::AddCollection(db::AddCollectionError::NotAuthorized(_))
            ),
            "the refusal ends the attempt before any commit: {error:?}"
        );
        assert!(
            script.change.lock().unwrap().is_some(),
            "a refused add never reaches the staging that would race another write"
        );
        assert!(
            db.get_collection("Widget").unwrap().is_none(),
            "a refused add creates nothing"
        );
    })
    .unwrap()
}

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_owned()))
}
