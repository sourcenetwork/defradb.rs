//! A query's tree holds exactly the live documents that match it.

use std::sync::Arc;

use db::sync_query::SyncQueryState;
use db::DB;
use document::NormalValue;
use query::mutator::DocMutator;

use document::Document;

use super::{leaf, sorted, Node, USERS, USERS_SDL};

#[test]
#[mantra_macros::req_test("defra.sync_query.tree")]
#[mantra_macros::req_test("defra.sync_query.tree.entry")]
fn the_tree_holds_each_matching_document_at_its_heads() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let ann = node.create("ann", 30).await;
        node.create("bob", 12).await;
        let cat = node.create("cat", 18).await;
        assert_eq!(
            node.status(&query.id).await.waiting,
            3,
            "writes wait for the drain, which they never wait on"
        );
        node.drain().await;

        let entries = node.entries(&query.id).await;
        assert_eq!(
            entries
                .iter()
                .map(|(key, _)| key.clone())
                .collect::<Vec<_>>(),
            sorted(&[&ann, &cat])
                .iter()
                .map(document::DocID::to_bytes)
                .collect::<Vec<_>>()
        );
        for (written, (key, value)) in [&ann, &cat]
            .iter()
            .map(|w| (w.doc_id.to_bytes(), w))
            .map(|(key, w)| (w, entries.iter().find(|(k, _)| *k == key).unwrap()))
        {
            assert_eq!(key.len(), 17);
            assert_eq!(*value, leaf(&[written.cid]));
        }
        let status = node.status(&query.id).await;
        assert_eq!(
            (status.state, status.waiting, status.complete),
            (SyncQueryState::Live, 0, true)
        );
        assert_eq!(status.root.as_ref().map(String::len), Some(64));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.update")]
fn an_update_moves_a_document_into_and_out_of_the_tree() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let ann = node.create("ann", 12).await;
        let bob = node.create("bob", 40).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&bob]));

        let ann = node.update(&ann.doc_id, "age", NormalValue::Int(20)).await;
        node.update(&bob.doc_id, "age", NormalValue::Int(3)).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));

        let ann = node
            .update(&ann.doc_id, "name", NormalValue::String("anne".into()))
            .await;
        node.drain().await;
        assert_eq!(
            node.entries(&query.id).await,
            vec![(ann.doc_id.to_bytes(), leaf(&[ann.cid]))],
            "a document that still matches gets its new heads"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.removal")]
fn delete_purge_and_truncate_take_documents_out() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add("{}").await;
        let ann = node.create("ann", 1).await;
        let bob = node.create("bob", 2).await;
        let cat = node.create("cat", 3).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&ann, &bob, &cat]));

        node.delete(&ann.doc_id).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&bob, &cat]));

        node.db
            .purge_by_doc_ids(USERS, std::slice::from_ref(&bob.doc_id), None)
            .await
            .unwrap();
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&cat]));

        node.db
            .truncate_collection_as(&defra_core::RequestContext::ambient(), USERS, None)
            .await
            .unwrap();
        node.drain().await;
        assert!(node.members(&query.id).await.is_empty());
        assert_eq!(node.status(&query.id).await.root, None);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.backfill")]
fn the_documents_that_existed_at_registration_are_backfilled_after_a_restart() {
    workers::block_on(async {
        let node = Node::open().await;
        let mut matching = Vec::new();
        for age in 0..600 {
            let written = node.create(&format!("u{age}"), age).await;
            if age >= 100 {
                matching.push(written);
            }
        }
        let query = node.add(r#"{"age": {"_gte": 100}}"#).await;
        assert_eq!(query.state, SyncQueryState::Backfilling);

        node.drain_pages(1).await;
        assert_eq!(
            node.members(&query.id).await.len(),
            156,
            "the first page covered ages 0..255, of which 100..255 match"
        );

        let store = Arc::clone(&node.store);
        drop(node);
        let restarted = Node::reopen(store).await;
        assert_eq!(
            restarted.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "the backfill's place outlives the restart"
        );
        restarted.drain_pages(1).await;
        assert_eq!(
            restarted.members(&query.id).await.len(),
            412,
            "the resumed page covered ages 256..511 instead of starting over"
        );
        restarted.drain().await;
        let status = restarted.status(&query.id).await;
        assert_eq!(
            (status.state, status.complete),
            (SyncQueryState::Live, true)
        );
        assert_eq!(
            restarted.members(&query.id).await,
            sorted(&matching.iter().collect::<Vec<_>>()),
            "every page of the backfill landed"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.race")]
fn a_write_that_read_the_registrations_before_a_registration_runs_again() {
    workers::block_on(async {
        let node = Node::open().await;
        let ann = node.create("ann", 10).await;
        let explicit =
            db::DbDocMutator::new(node.db.clone(), node.db.new_txn(false).await.unwrap());
        let mut doc = explicit
            .get_for_update(USERS, &ann.doc_id)
            .await
            .unwrap()
            .unwrap();
        doc.set("age", NormalValue::Int(50)).unwrap();
        explicit
            .update(
                USERS,
                doc,
                rapidhash::RapidHashSet::from_iter(["age".to_string()]),
            )
            .await
            .unwrap();

        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        node.drain().await;
        assert!(
            node.members(&query.id).await.is_empty(),
            "the backfill saw age 10"
        );

        let error = explicit
            .take_txn()
            .await
            .unwrap()
            .commit()
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                db::Error::Datastore(datastore::Error::Storage(error)) if error.is_txn_conflict()
            ),
            "{error}"
        );
        let ann = node.update(&ann.doc_id, "age", NormalValue::Int(50)).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.status")]
fn status_reports_the_waiting_documents_and_a_complete_root() {
    workers::block_on(async {
        let node = Node::open().await;
        let ann = node.create("ann", 30).await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let status = node.status(&query.id).await;
        assert_eq!(
            (
                status.state,
                status.root.clone(),
                status.waiting,
                status.complete
            ),
            (SyncQueryState::Backfilling, None, 0, false)
        );
        node.update(&ann.doc_id, "name", NormalValue::String("anne".into()))
            .await;
        node.create("bob", 40).await;
        let status = node.status(&query.id).await;
        assert_eq!((status.waiting, status.complete), (2, false));

        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!(
            (status.state, status.waiting, status.complete),
            (SyncQueryState::Live, 0, true)
        );
        assert!(status.root.is_some());
        let unknown = "0".repeat(64);
        assert_eq!(
            node.db
                .sync_query_status(&unknown)
                .await
                .unwrap_err()
                .to_string(),
            format!("sync query not found: {unknown}")
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.schema_patch")]
fn a_filtered_field_cannot_be_dropped_or_renamed() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"_not": {"name": {"_eq": "ann"}}}"#).await;
        let context = defra_core::RequestContext::ambient();
        for patch in [
            r#"[{"op":"remove","path":"/Users/Fields/name"}]"#,
            r#"[{"op":"replace","path":"/Users/Fields/name/Name","value":"title"}]"#,
        ] {
            let error = node
                .db
                .patch_collection(&context, patch, None)
                .await
                .unwrap_err();
            assert_eq!(
                error.to_string(),
                format!(
                    "cannot drop or rename field name: sync query {} filters on it",
                    query.id
                ),
                "{patch}"
            );
        }

        node.db.remove_sync_query(&query.id).await.unwrap();
        node.db
            .patch_collection(
                &context,
                r#"[{"op":"remove","path":"/Users/Fields/name"}]"#,
                None,
            )
            .await
            .unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree")]
fn null_document_id_and_deep_filters_match_as_queries_do() {
    workers::block_on(async {
        let node = Node::open().await;
        let ann = node.create("ann", 30).await;
        let doc = Document::from_json_str(r#"{"age": 40}"#, node.version()).unwrap();
        let nameless = node.mutator().create(USERS, doc).await.unwrap().doc_id;
        let unnamed = node.add(r#"{"name": {"_eq": null}}"#).await;
        let listed = node.add(r#"{"name": {"_in": [null, "zed"]}}"#).await;
        let by_id = node
            .add(&format!(r#"{{"_docID": {{"_eq": "{}"}}}}"#, ann.doc_id))
            .await;
        let deepest_and = node
            .add(
                &(0..49).fold(r#"{"age": {"_gte": 35}}"#.to_string(), |inner, _| {
                    format!(r#"{{"_and": [{inner}]}}"#)
                }),
            )
            .await;
        let deepest_not = node
            .add(
                &(0..48).fold(r#"{"age": {"_gte": 35}}"#.to_string(), |inner, _| {
                    format!(r#"{{"_not": {inner}}}"#)
                }),
            )
            .await;
        node.drain().await;
        assert_eq!(node.members(&unnamed.id).await, vec![nameless.clone()]);
        assert_eq!(node.members(&listed.id).await, vec![nameless.clone()]);
        assert_eq!(node.members(&by_id.id).await, vec![ann.doc_id.clone()]);
        assert_eq!(node.members(&deepest_and.id).await, vec![nameless.clone()]);
        assert_eq!(node.members(&deepest_not.id).await, vec![nameless]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree")]
fn an_explicit_transaction_lands_in_the_tree_only_when_it_commits() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add("{}").await;
        let write = |name: &str| {
            Document::from_json_str(
                &format!(r#"{{"name": "{name}", "age": 1}}"#),
                node.version(),
            )
            .unwrap()
        };
        let committed =
            db::DbDocMutator::new(node.db.clone(), node.db.new_txn(false).await.unwrap());
        let kept = committed.create(USERS, write("kept")).await.unwrap().doc_id;
        let discarded =
            db::DbDocMutator::new(node.db.clone(), node.db.new_txn(false).await.unwrap());
        discarded.create(USERS, write("gone")).await.unwrap();
        committed.take_txn().await.unwrap().commit().await.unwrap();
        discarded.take_txn().await.unwrap().discard().unwrap();
        node.drain().await;
        assert_eq!(node.members(&query.id).await, vec![kept]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
#[mantra_macros::req_test("defra.sync_query.schema_patch")]
fn switching_the_active_version_backfills_again_and_keeps_the_filtered_fields() {
    workers::block_on(async {
        let node = Node::open().await;
        let first = node.version().version_id;
        node.create("ann", 30).await;
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let named = node.add(r#"{"name": {"_eq": "ann"}}"#).await;
        let emailed = node.add(r#"{"email": {"_eq": null}}"#).await;
        node.drain().await;

        let error = node
            .db
            .set_active_collection_version(&first)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot drop or rename field email: sync query {} filters on it", emailed.id)
        );
        node.db.remove_sync_query(&emailed.id).await.unwrap();
        node.db.set_active_collection_version(&first).await.unwrap();
        assert_eq!(
            node.status(&named.id).await.state,
            SyncQueryState::Backfilling,
            "the documents migrate to another version, which no write notes"
        );
        node.drain().await;
        let status = node.status(&named.id).await;
        assert_eq!((status.state, status.complete), (SyncQueryState::Live, true));
        assert_eq!(node.members(&named.id).await.len(), 1);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.schema_patch")]
fn patching_an_older_version_cannot_activate_one_without_a_filtered_field() {
    workers::block_on(async {
        let node = Node::open().await;
        let first = node.version().version_id;
        let context = defra_core::RequestContext::ambient();
        node.db
            .patch_collection(
                &context,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let emailed = node.add(r#"{"email": {"_eq": "a@b.c"}}"#).await;
        let patch = format!(
            r#"[{{"op":"add","path":"/{first}/Fields/-","value":{{"Name":"zip","Kind":"String"}}}}]"#
        );
        let error = node
            .db
            .patch_collection(&context, &patch, None)
            .await
            .unwrap_err();
        assert_eq!(
            error.to_string(),
            format!("cannot drop or rename field email: sync query {} filters on it", emailed.id)
        );
        node.db.remove_sync_query(&emailed.id).await.unwrap();
        node.db.patch_collection(&context, &patch, None).await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
fn patching_a_field_into_the_active_version_backfills_again() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let ann = node.create("ann", 30).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));

        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            node.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "a new active version restarts the backfill"
        );
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!((status.state, status.complete), (SyncQueryState::Live, true));
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
fn activating_a_version_in_place_backfills_again() {
    workers::block_on(async {
        let node = Node::open().await;
        let first = node.version().version_id;
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let second = node.version().version_id;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        node.drain().await;

        let patch = format!(
            r#"[{{"op":"replace","path":"/{first}/IsActive","value":true}},{{"op":"replace","path":"/{second}/IsActive","value":false}}]"#
        );
        node.db
            .patch_collection(&defra_core::RequestContext::ambient(), &patch, None)
            .await
            .unwrap();
        assert_eq!(node.version().version_id, first, "the older version is active in place");
        assert_eq!(
            node.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "an activation in place restarts the backfill"
        );
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!((status.state, status.complete), (SyncQueryState::Live, true));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
fn adding_an_active_version_backfills_again() {
    workers::block_on(async {
        let node = Node::open().await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!(
            (status.state, status.complete),
            (SyncQueryState::Live, true)
        );
        let old = node.version();
        let block = schema::generate_collection_block_full(
            None,
            &[],
            2,
            &[old.version_id.parse().unwrap()],
        )
        .unwrap();
        let txn = node.db.new_txn(false).await.unwrap();
        txn.blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        txn.commit().await.unwrap();
        let mut added = old.clone();
        added.version_id = block.cid.to_string();
        added.is_active = true;
        let patch = serde_json::json!([
            {"op": "replace", "path": "/Users/IsActive", "value": false},
            {"op": "add", "path": format!("/{}", added.version_id), "value": added}
        ]);
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                &patch.to_string(),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            node.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "an added active version restarts the backfill"
        );
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!(
            (status.state, status.complete),
            (SyncQueryState::Live, true)
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
fn setting_a_migration_backfills_again() {
    workers::block_on(async {
        let node = Node::open_with_lens().await;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let ann = node.create("ann", 30).await;
        node.drain().await;
        let first = node.version().version_id;
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let second = node.version().version_id;
        node.drain().await;

        node.db
            .set_migration(
                lens::LensConfig::new(
                    &first,
                    &second,
                    lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
                ),
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            node.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "setting a migration restarts the backfill"
        );
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!((status.state, status.complete), (SyncQueryState::Live, true));
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.migration")]
fn changing_a_transform_in_place_backfills_again() {
    workers::block_on(async {
        let node = Node::open_with_lens().await;
        let first = node.version().version_id;
        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"email","Kind":"String"}}]"#,
                None,
            )
            .await
            .unwrap();
        let second = node.version().version_id;
        let query = node.add(r#"{"age": {"_gte": 18}}"#).await;
        let ann = node.create("ann", 30).await;
        node.drain().await;
        node.db
            .set_migration(
                lens::LensConfig::new(
                    &first,
                    &second,
                    lens::LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
                ),
                None,
            )
            .await
            .unwrap();
        node.drain().await;

        node.db
            .patch_collection(
                &defra_core::RequestContext::ambient(),
                r#"[{"op":"remove","path":"/Users/PreviousVersion/Transform"}]"#,
                None,
            )
            .await
            .unwrap();
        assert_eq!(
            node.status(&query.id).await.state,
            SyncQueryState::Backfilling,
            "changing the transform in place restarts the backfill"
        );
        node.drain().await;
        let status = node.status(&query.id).await;
        assert_eq!((status.state, status.complete), (SyncQueryState::Live, true));
        assert_eq!(node.members(&query.id).await, sorted(&[&ann]));
    })
    .unwrap();
}

type RaceWrite =
    Arc<dyn Fn() -> std::pin::Pin<Box<dyn std::future::Future<Output = ()> + Send>> + Send + Sync>;

struct RacingStore {
    inner: Arc<storage::RegolithStore>,
    race: RaceWrite,
    armed: Arc<std::sync::atomic::AtomicBool>,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
}

impl storage::corekv::private::Sealed for RacingStore {}

#[async_trait::async_trait]
impl storage::corekv::Store for RacingStore {
    fn crdts(&self) -> &storage::Crdts {
        self.inner.crdts()
    }

    async fn allocate(
        &self,
        key: &[u8],
        count: u64,
    ) -> storage::corekv::Result<std::ops::Range<u64>> {
        self.inner.allocate(key, count).await
    }

    async fn new_txn(
        &self,
        readonly: bool,
    ) -> storage::corekv::Result<Box<dyn storage::corekv::Txn>> {
        self.inner.new_txn(readonly).await
    }

    async fn transact_retry(
        &self,
        options: storage::corekv::RetryOptions,
        attempt: storage::corekv::RetryAttempt,
    ) -> std::result::Result<storage::corekv::RetryAttemptValue, storage::corekv::RetryAttemptError>
    {
        let attempt = Box::new(RacingAttempt {
            inner: attempt,
            race: Arc::clone(&self.race),
            armed: Arc::clone(&self.armed),
            attempts: Arc::clone(&self.attempts),
        });
        self.inner.transact_retry(options, attempt).await
    }

    async fn close(&self) -> storage::corekv::Result<()> {
        self.inner.close().await
    }
}

struct RacingAttempt {
    inner: storage::corekv::RetryAttempt,
    race: RaceWrite,
    armed: Arc<std::sync::atomic::AtomicBool>,
    attempts: Arc<std::sync::atomic::AtomicUsize>,
}

impl storage::corekv::RetryAttemptFn for RacingAttempt {
    fn run<'a>(
        &'a mut self,
        txn: &'a mut dyn storage::corekv::RetryTxn,
    ) -> storage::corekv::RetryAttemptFuture<'a> {
        Box::pin(async move {
            self.attempts
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let output = self.inner.run(txn).await?;
            if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
                (self.race)().await;
            }
            Ok(output)
        })
    }
}

#[test]
#[mantra_macros::req_test("defra.sync_query.tree.removal")]
fn a_document_created_during_a_truncate_leaves_the_tree() {
    workers::block_on(async {
        let inner = Arc::new(storage::RegolithStore::in_memory().unwrap());
        let armed = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let attempts = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let drained_during = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let created = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let race: RaceWrite = {
            let inner = Arc::clone(&inner);
            let drained_during = Arc::clone(&drained_during);
            let created = Arc::clone(&created);
            Arc::new(move || {
                let inner = Arc::clone(&inner);
                let drained_during = Arc::clone(&drained_during);
                let created = Arc::clone(&created);
                Box::pin(async move {
                    let racer = Node::attach(
                        Arc::clone(&inner),
                        DB::open((*inner).clone()).await.unwrap(),
                    );
                    racer.create("created", 42).await;
                    created.store(true, std::sync::atomic::Ordering::SeqCst);
                    racer.drain().await;
                    let listed = racer.db.list_sync_queries().await.unwrap();
                    let query = listed.first().expect("the query is registered");
                    if racer.members(&query.id).await.len() == 2 {
                        drained_during.store(true, std::sync::atomic::Ordering::SeqCst);
                    }
                })
            })
        };
        let store = RacingStore {
            inner: Arc::clone(&inner),
            race,
            armed: Arc::clone(&armed),
            attempts: Arc::clone(&attempts),
        };
        let mut raw = DB::open(store).await.unwrap();
        raw.set_lens_store(Arc::new(lens::MemoryTransformStore::new()));
        let node = Node {
            store: Arc::clone(&inner),
            db: Arc::new(raw),
        };
        node.db
            .add_collection(&defra_core::RequestContext::ambient(), USERS_SDL)
            .await
            .unwrap();
        let query = node.add("{}").await;
        node.create("ann", 1).await;
        node.drain().await;
        assert_eq!(node.members(&query.id).await.len(), 1);

        armed.store(true, std::sync::atomic::Ordering::SeqCst);
        node.db
            .truncate_collection_as(&defra_core::RequestContext::ambient(), USERS, None)
            .await
            .unwrap();
        assert!(
            created.load(std::sync::atomic::Ordering::SeqCst),
            "a writer created a document during the truncate"
        );
        assert!(
            drained_during.load(std::sync::atomic::Ordering::SeqCst),
            "the created document was in the tree before the truncate deleted its value"
        );
        node.drain().await;
        assert_eq!(
            node.members(&query.id).await,
            Vec::<document::DocID>::new(),
            "a document created during the truncate leaves the tree"
        );
        assert_eq!(node.status(&query.id).await.root, None);
    })
    .unwrap();
}
