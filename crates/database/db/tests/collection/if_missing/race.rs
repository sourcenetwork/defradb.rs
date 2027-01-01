//! An add that loses its commit to another add, decided again. A client cannot
//! order the two commits, so a store wrapper commits the other one between
//! this add's reads and its commit.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use async_trait::async_trait;
use regolith::sync::{OnceCell, SegQueue};
use storage::corekv::{
    private::Sealed, Result as KvResult, RetryAttempt, RetryAttemptError, RetryAttemptValue,
    RetryOptions, Store, Txn,
};

use acp::{DocumentACP, DocumentPermission, Identity};
use identity::Did;

use super::*;

/// What another caller does to the collections.
pub(crate) enum Other {
    Add(&'static str),
    AddAs(&'static str, &'static str),
    Patch(&'static str),
    Delete(&'static str),
    /// Only deleting a collection's last version hides it from open transactions.
    DeleteVersions(&'static str),
}

#[derive(Default)]
pub(crate) struct Script {
    db: OnceCell<std::sync::Weak<DB>>,
    /// Committed together while an add stages what it creates.
    pub(crate) while_staging: SegQueue<Vec<Other>>,
    /// Committed together just before an add's engine transaction begins.
    before_attempts: SegQueue<Vec<Other>>,
    /// Committed together once an add's engine transaction ended.
    after_attempts: SegQueue<Vec<Other>>,
    running: AtomicBool,
    in_attempt: AtomicBool,
    transactions: AtomicUsize,
}

impl Script {
    async fn run(&self, due: &SegQueue<Vec<Other>>) {
        let Some(db) = self.db.get().and_then(std::sync::Weak::upgrade) else {
            return;
        };
        // What the script does reaches the store again and must not run it.
        if self.running.swap(true, Ordering::SeqCst) {
            return;
        }
        let ctx = RequestContext::default();
        for step in due.pop().into_iter().flatten() {
            match step {
                Other::Add(sdl) => {
                    db.add_collection(&ctx, sdl).await.unwrap();
                }
                Other::AddAs(did, sdl) => {
                    db.add_collection(&acting_as(did), sdl).await.unwrap();
                }
                Other::Patch(patch) => {
                    db.patch_collection(&ctx, patch, None).await.unwrap();
                }
                Other::Delete(name) => db.delete_collection(name).await.unwrap(),
                Other::DeleteVersions(name) => {
                    let version = db.get_collection(name).unwrap().unwrap().schema_arc();
                    db.delete_collection_versions_batch(vec![version.version_id.clone()])
                        .await
                        .unwrap();
                }
            }
        }
        self.running.store(false, Ordering::SeqCst);
    }
}

/// A store that runs its script while an add stages its collections.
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
        // Part IDs are assigned after the attempt reads the definitions.
        if key == b"s/seq/document-part" {
            self.script.run(&self.script.while_staging).await;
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
        if !self.script.running.load(Ordering::SeqCst) {
            self.script.transactions.fetch_add(1, Ordering::SeqCst);
        }
        self.script.run(&self.script.before_attempts).await;
        let outer = self.script.in_attempt.swap(true, Ordering::SeqCst);
        let outcome = self.inner.transact_retry(options, attempt).await;
        self.script.in_attempt.store(outer, Ordering::SeqCst);
        self.script.run(&self.script.after_attempts).await;
        outcome
    }

    async fn close(&self) -> KvResult<()> {
        self.inner.close().await
    }
}

pub(crate) fn racing_with(options: db::DbOptions) -> (Arc<DB>, Arc<Script>) {
    let script = Arc::new(Script::default());
    let store = RacingStore {
        inner: RegolithStore::in_memory().unwrap(),
        script: Arc::clone(&script),
    };
    let db = Arc::new(DB::with_options(store, options).unwrap());
    script.db.set(Arc::downgrade(&db)).unwrap();
    (db, script)
}

fn racing() -> (Arc<DB>, Arc<Script>) {
    racing_with(db::DbOptions::default())
}

const ADD_AGE: &str =
    r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"age","Kind":"Int"}}]"#;

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn an_add_that_loses_to_the_same_definition_keeps_it() {
    workers::block_on(async {
        let (db, script) = racing();
        script.while_staging.push(vec![Other::Add(USERS)]);

        let kept = db
            .add_collection_with(&RequestContext::default(), USERS, IfExists::KeepSame)
            .await
            .unwrap();

        assert!(script.while_staging.is_empty(), "the other add committed");
        let stored = db.get_collection("Users").unwrap().unwrap().schema_arc();
        assert_eq!(kept.len(), 1);
        assert_eq!(kept[0].version_id, stored.version_id);
        assert_eq!(kept[0].root_id, stored.root_id, "the winner's collection");
        assert_eq!(db.get_all_collection_versions().await.unwrap().len(), 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn an_add_that_loses_to_another_definition_is_told_it_differs() {
    workers::block_on(async {
        let (db, script) = racing();
        script.while_staging.push(vec![Other::Add(PATCHED_USERS)]);

        let error = db
            .add_collection_with(
                &RequestContext::default(),
                &format!("{USERS} type Book {{ title: String }}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap_err();

        assert!(
            matches!(
                error,
                db::Error::AddCollection(AddCollectionError::DefinitionDiffers(_))
            ),
            "{error:?}"
        );
        assert_eq!(
            db.list_collections().unwrap(),
            ["Users"],
            "nothing is added"
        );
        assert_eq!(db.get_all_collection_versions().await.unwrap().len(), 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_new_collection_is_hashed_with_the_id_the_winner_of_the_race_keeps() {
    workers::block_on(async {
        let book = "type Book { title: String owner: Users }";
        let alone = with_patched_users().await;
        alone
            .add_collection(&RequestContext::default(), book)
            .await
            .unwrap();
        let own = stored_under_its_own_ids(&alone, "Book").await;

        let (db, script) = racing();
        // Patched, so it keeps an ID its SDL no longer parses to.
        script
            .while_staging
            .push(vec![Other::Add(USERS), Other::Patch(ADD_AGE)]);
        let answer = db
            .add_collection_with(
                &RequestContext::default(),
                &format!("{PATCHED_USERS} {book}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap();

        let names: Vec<_> = answer.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["Users", "Book"]);
        let added = stored_under_its_own_ids(&db, "Book").await;
        assert_eq!(added.version_id, own.version_id);
        assert_eq!(added.fields, own.fields);
        let users = db.get_collection("Users").unwrap().unwrap().schema_arc();
        assert_eq!(answer[0].version_id, users.version_id);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_collection_deleted_during_the_add_is_added_again() {
    workers::block_on(async {
        let (db, script) = racing();
        db.add_collection(&RequestContext::default(), USERS)
            .await
            .unwrap();
        script.while_staging.push(vec![Other::Delete("Users")]);

        let added = db
            .add_collection_with(
                &RequestContext::default(),
                &format!("{USERS} type Note {{ text: String }}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap();

        assert_eq!(added.len(), 2);
        let mut names = db.list_collections().unwrap();
        names.sort();
        assert_eq!(names, ["Note", "Users"]);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_counterpart_that_changed_before_the_add_read_it_decides() {
    workers::block_on(async {
        let (db, script) = racing();
        let ctx = RequestContext::default();
        let book = "type Book { name: String author: Author }";
        db.add_collection(&ctx, &format!("type Author {{ name: String }} {book}"))
            .await
            .unwrap();
        // Author's side becomes the primary one, so the stored Book's is not.
        script.before_attempts.push(vec![
            Other::Delete("Book"),
            Other::Delete("Author"),
            Other::Add(
                "type Author { name: String book: Book @primary } \
                 type Book { name: String author: Author }",
            ),
        ]);

        let kept = db
            .add_collection_with(&ctx, book, IfExists::KeepSame)
            .await
            .unwrap();

        assert!(script.before_attempts.is_empty(), "the other add committed");
        let stored = db.get_collection("Book").unwrap().unwrap().schema_arc();
        assert_eq!(kept[0].version_id, stored.version_id);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn an_add_whose_kept_collections_keep_changing_stops() {
    workers::block_on(async {
        let (db, script) = racing_with(db::DbOptions::default().with_max_txn_retries(1));
        // One re-run and then one more preparation is all the budget allows.
        for _ in 0..4 {
            script.before_attempts.push(vec![Other::Add(USERS)]);
            script.before_attempts.push(vec![Other::Delete("Users")]);
        }

        let error = db
            .add_collection_with(&RequestContext::default(), USERS, IfExists::KeepSame)
            .await
            .unwrap_err();

        assert_eq!(
            error.to_string(),
            "the stored collections kept changing while these were added: transaction conflict. Please retry"
        );
        assert!(script.transactions.load(Ordering::SeqCst) <= 4);
    })
    .unwrap()
}

/// The plain add re-runs its attempt on a lost commit, so it answers the
/// refusal a fresh caller would get instead of passing the engine's conflict
/// text on: the same definition added beside it is refused as existing, and
/// the caller never sees "transaction conflict".
#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn without_the_option_a_lost_commit_reruns_and_refuses_the_existing_collection() {
    workers::block_on(async {
        let (db, script) = racing();
        script.while_staging.push(vec![Other::Add(USERS)]);

        let error = db
            .add_collection(&RequestContext::default(), USERS)
            .await
            .unwrap_err();

        assert!(
            matches!(
                error,
                db::Error::AddCollection(AddCollectionError::Create(_))
            ),
            "{error:?}"
        );
        assert_eq!(error.to_string(), "collection already exists. Name: Users");
        assert!(
            !error.to_string().contains("transaction conflict"),
            "{error}"
        );
        // One engine-retried transaction: the outer call, whose second attempt
        // is the one that refuses.
        assert_eq!(script.transactions.load(Ordering::SeqCst), 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn in_a_transaction_the_conflict_goes_to_its_caller() {
    workers::block_on(async {
        let (db, script) = racing();
        let ctx = RequestContext::default();
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let handle = registry.begin_as(&ctx, false).await.unwrap();
        script.while_staging.push(vec![Other::Add(USERS)]);
        registry
            .add_collection(&ctx, handle.as_str(), USERS, IfExists::KeepSame)
            .await
            .unwrap();

        let error = registry.commit(&handle).await.unwrap_err();

        assert!(
            error.to_string().contains("transaction conflict"),
            "{error}"
        );
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_new_relation_names_the_target_that_replaced_the_one_it_was_prepared_with() {
    workers::block_on(async {
        let (db, script) = racing();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, USERS).await.unwrap();
        // The SDL does not define Users, and Users becomes another collection.
        script
            .before_attempts
            .push(vec![Other::Delete("Users"), Other::Add(PATCHED_USERS)]);

        let added = db
            .add_collection_with(
                &ctx,
                "type Book { title: String owner: Users }",
                IfExists::KeepSame,
            )
            .await
            .unwrap();

        assert!(script.before_attempts.is_empty(), "the target was replaced");
        let users = db.get_collection("Users").unwrap().unwrap().schema_arc();
        let owner = added[0].fields.iter().find(|f| f.name == "owner").unwrap();
        let schema::FieldKind::Relation { collection_id, .. } = &owner.kind else {
            panic!("{owner:?}");
        };
        assert_eq!(collection_id, &users.collection_id);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_collection_deleted_after_it_was_kept_stays_deleted() {
    workers::block_on(async {
        let (db, script) = racing();
        let ctx = RequestContext::default();
        db.add_collection(&ctx, USERS).await.unwrap();
        script
            .after_attempts
            .push(vec![Other::DeleteVersions("Users")]);
        let registry = DbTransactionRegistry::new(Arc::clone(&db));
        let reader = registry.begin_as(&ctx, true).await.unwrap();

        db.add_collection_with(&ctx, USERS, IfExists::KeepSame)
            .await
            .unwrap();

        assert!(script.after_attempts.is_empty(), "the deletion committed");
        let seen = registry
            .get_collections_in_txn_as(&ctx, reader.as_str())
            .await
            .unwrap();
        assert!(seen.is_empty(), "the deletion's guard was lifted");
    })
    .unwrap()
}

const ALICE: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const BOB: &str = "did:key:z6MkfXG2FkNy3u7Eg3jm8e2YQpGz7Z1JqWgHDAP1hLk9r2bR";
const LEDGER: &str =
    r#"type Ledger @branchable @policy(id: "p1", resource: "ledger") { entry: String }"#;

fn acting_as(did: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(did.to_owned()))
}

/// An access control that cannot join a transaction, and notes a registration
/// made while an attempt runs.
struct OutsideAcp {
    inner: acp::LocalDocumentACP,
    script: Arc<Script>,
    inside: AtomicUsize,
    registrations: AtomicUsize,
}

#[async_trait]
impl DocumentACP for OutsideAcp {
    async fn register_doc_object(
        &self,
        actor: &Did,
        policy: &str,
        resource: &str,
        doc: &str,
        relationships: &[acp::DerivedRelationship],
    ) -> acp::Result<()> {
        if self.script.in_attempt.load(Ordering::SeqCst) {
            self.inside.fetch_add(1, Ordering::SeqCst);
        }
        self.registrations.fetch_add(1, Ordering::SeqCst);
        self.inner
            .register_doc_object(actor, policy, resource, doc, relationships)
            .await
    }

    async fn is_doc_registered(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        self.inner.is_doc_registered(policy, resource, doc).await
    }

    async fn get_doc_owner(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<Option<Did>> {
        self.inner.get_doc_owner(policy, resource, doc).await
    }

    async fn check_doc_access(
        &self,
        actor: &Identity,
        permission: DocumentPermission,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<bool> {
        self.inner
            .check_doc_access(actor, permission, policy, resource, doc)
            .await
    }

    async fn add_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn delete_actor_relationship(
        &self,
        _requestor: &Did,
        _target: &Did,
        _policy: &str,
        _collection: &str,
        _doc: &str,
        _relation: &str,
        _managing: &[String],
    ) -> acp::Result<bool> {
        Ok(false)
    }

    async fn unregister_doc_object(
        &self,
        policy: &str,
        resource: &str,
        doc: &str,
    ) -> acp::Result<()> {
        self.inner
            .unregister_doc_object(policy, resource, doc)
            .await
    }
}

fn outside_acp(db: &DB, script: &Arc<Script>) -> Arc<OutsideAcp> {
    let acp = Arc::new(OutsideAcp {
        inner: acp::LocalDocumentACP::new(Arc::new(acp::MemoryAcpStore::new())),
        script: Arc::clone(script),
        inside: AtomicUsize::new(0),
        registrations: AtomicUsize::new(0),
    });
    db.set_document_acp(acp.clone());
    acp
}

async fn owner(acp: &OutsideAcp, collection: &schema::CollectionVersion) -> Option<String> {
    acp.inner
        .get_doc_owner("p1", "ledger", &collection.collection_id)
        .await
        .unwrap()
        .map(|did| did.to_string())
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.missing")]
fn a_remote_access_control_is_told_outside_the_attempt() {
    workers::block_on(async {
        let (db, script) = racing();
        let acp = outside_acp(&db, &script);

        let added = db
            .add_collection_with(&acting_as(ALICE), LEDGER, IfExists::KeepSame)
            .await
            .unwrap();

        assert_eq!(owner(&acp, &added[0]).await.as_deref(), Some(ALICE));
        assert_eq!(acp.registrations.load(Ordering::SeqCst), 1);
        assert_eq!(acp.inside.load(Ordering::SeqCst), 0);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn losing_to_another_caller_leaves_the_collection_to_its_owner() {
    workers::block_on(async {
        let (db, script) = racing();
        let acp = outside_acp(&db, &script);
        script.while_staging.push(vec![Other::AddAs(BOB, LEDGER)]);

        let kept = db
            .add_collection_with(&acting_as(ALICE), LEDGER, IfExists::KeepSame)
            .await
            .unwrap();

        assert_eq!(owner(&acp, &kept[0]).await.as_deref(), Some(BOB));
        assert_eq!(acp.registrations.load(Ordering::SeqCst), 1);
        assert_eq!(db.get_all_collection_versions().await.unwrap().len(), 1);
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_registration_that_fails_adds_nothing() {
    workers::block_on(async {
        let (db, script) = racing();
        let acp = outside_acp(&db, &script);
        let id = query::parse_sdl(LEDGER).unwrap().remove(0).collection_id;
        acp.inner
            .register_doc_object(&Did::new(BOB).unwrap(), "p1", "ledger", &id, &[])
            .await
            .unwrap();

        let error = db
            .add_collection_with(&acting_as(ALICE), LEDGER, IfExists::KeepSame)
            .await
            .unwrap_err();

        assert!(error.to_string().contains("already registered"), "{error}");
        assert!(db.list_collections().unwrap().is_empty());
    })
    .unwrap()
}

const JOURNAL: &str =
    r#"type Journal @branchable @policy(id: "p1", resource: "ledger") { entry: String }"#;

#[test]
#[mantra_macros::req_test("defra.collection_version.define.if_missing.concurrent")]
fn a_registration_that_failed_is_forgotten_once_it_is_not_owed() {
    workers::block_on(async {
        let (db, script) = racing();
        let acp = outside_acp(&db, &script);
        db.add_collection(&acting_as(ALICE), JOURNAL).await.unwrap();
        let id = query::parse_sdl(LEDGER).unwrap().remove(0).collection_id;
        acp.inner
            .register_doc_object(&Did::new(BOB).unwrap(), "p1", "ledger", &id, &[])
            .await
            .unwrap();
        // Alice's registration of Ledger fails. Bob then adds it, so it is not
        // hers to register, and the Journal she meant to keep is gone.
        script.before_attempts.push(vec![]);
        script
            .before_attempts
            .push(vec![Other::AddAs(BOB, LEDGER), Other::Delete("Journal")]);

        let added = db
            .add_collection_with(
                &acting_as(ALICE),
                &format!("{JOURNAL} {LEDGER}"),
                IfExists::KeepSame,
            )
            .await
            .unwrap();

        assert!(script.before_attempts.is_empty());
        assert_eq!(added.len(), 2);
        let mut names = db.list_collections().unwrap();
        names.sort();
        assert_eq!(names, ["Journal", "Ledger"]);
    })
    .unwrap()
}
