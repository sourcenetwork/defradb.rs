//! The node-local `@docIDBitmap` flag a synced definition takes from its root.

use std::sync::Arc;

use async_trait::async_trait;
use blockstore::{Blockstore, DefraBlockstore};
use cid::Cid;
use db::{database::DB, merge::merge_handler::DbMergeHandler};
use defra_core::block::{
    Block, CollectionDefinitionDeltaPayload, CrdtDelta, DAGLink, FieldDefinitionDeltaPayload,
};
use defra_core::merge::{BlockMetadata, MergeOutcome};
use defra_core::RequestContext;
use storage::RegolithStore;

const SDL: &str = "type Users @docIDBitmap { name: String }";

/// Clears the flag when the merge loads a field block, which is after it read
/// the predecessor and before it opens its write transaction.
struct ClearsFlagOnRead<B> {
    inner: Arc<B>,
    db: Arc<DB>,
    replace: bool,
}

#[cfg_attr(not(target_arch = "wasm32"), async_trait)]
#[cfg_attr(target_arch = "wasm32", async_trait(?Send))]
impl<B> Blockstore for ClearsFlagOnRead<B>
where
    B: Blockstore,
{
    async fn get(&self, cid: &Cid) -> blockstore::Result<Option<bytes::Bytes>> {
        if self.replace {
            self.db
                .delete_collections(vec!["Users".into()], false)
                .await
                .unwrap();
            self.db
                .add_collection(&RequestContext::ambient(), "type Users { name: String }")
                .await
                .unwrap();
        } else {
            patch(
                &self.db,
                r#"[{"op":"replace","path":"/Users/DocIDBitmap","value":false}]"#,
            )
            .await;
        }
        self.inner.get(cid).await
    }

    async fn put(&self, cid: &Cid, data: &[u8]) -> blockstore::Result<()> {
        self.inner.put(cid, data).await
    }

    async fn put_many(&self, blocks: &[(&Cid, &[u8])]) -> blockstore::Result<()> {
        self.inner.put_many(blocks).await
    }

    async fn has(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.has(cid).await
    }

    async fn delete(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.delete(cid).await
    }

    async fn get_size(&self, cid: &Cid) -> blockstore::Result<Option<usize>> {
        self.inner.get_size(cid).await
    }

    async fn all_cids(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.all_cids().await
    }

    fn hash_on_read(&self, enabled: bool) {
        self.inner.hash_on_read(enabled);
    }

    async fn is_merged(&self, cid: &Cid) -> blockstore::Result<bool> {
        self.inner.is_merged(cid).await
    }

    async fn mark_as_merged(&self, cid: &Cid) -> blockstore::Result<()> {
        self.inner.mark_as_merged(cid).await
    }

    async fn mark_batch_as_merged(&self, cids: &[Cid]) -> blockstore::Result<()> {
        self.inner.mark_batch_as_merged(cids).await
    }

    async fn get_unmerged(&self) -> blockstore::Result<Vec<Cid>> {
        self.inner.get_unmerged().await
    }
}

async fn patch(db: &Arc<DB>, patch: &str) {
    db.patch_collection(&RequestContext::ambient(), patch, None)
        .await
        .unwrap();
}

async fn flags(db: &DB) -> Vec<bool> {
    db.get_all_collection_versions()
        .await
        .unwrap()
        .iter()
        .filter(|version| version.name == "Users")
        .map(|version| version.docid_bitmap)
        .collect()
}

/// Refused if two versions of the root disagree on the flag.
async fn assert_a_later_patch_is_accepted(db: &Arc<DB>) {
    patch(
        db,
        r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"size","Kind":"Int"}}]"#,
    )
    .await;
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_flag_cleared_during_a_definition_merge_holds_for_the_synced_version() {
    check_merge(false);
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_replaced_predecessor_cannot_restore_a_stale_flag() {
    check_merge(true);
}

fn check_merge(replace: bool) {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(&RequestContext::ambient(), SDL)
            .await
            .unwrap();
        if replace {
            // Recreating the original SDL would otherwise reuse the predecessor ID.
            patch(
                &db,
                r#"[{"op":"add","path":"/Users/Fields/-","value":{"Name":"extra","Kind":"Int"}}]"#,
            )
            .await;
        }
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let field = Block::new(
            CrdtDelta::FieldDefinition(
                FieldDefinitionDeltaPayload::new(1)
                    .with_name("age")
                    .with_scalar_kind(4),
            ),
            vec![],
            vec![],
        );
        let field_cid = field.generate_cid().unwrap();
        blocks
            .put(&field_cid, &field.to_dag_cbor().unwrap())
            .await
            .unwrap();
        let held = db.get_collection("Users").unwrap().unwrap();
        if replace {
            assert_ne!(held.version_id(), held.schema().collection_id);
        }
        let payload = CollectionDefinitionDeltaPayload::new(2);
        let definition = Block::new(
            CrdtDelta::CollectionDefinition(Box::new(payload.clone())),
            vec![held.version_id().parse().unwrap()],
            vec![DAGLink::new("age", field_cid)],
        );
        let handler = DbMergeHandler::new(
            db.clone(),
            Arc::new(ClearsFlagOnRead {
                inner: blocks,
                replace,
                db: db.clone(),
            }),
        );

        let outcome = handler
            .process_collection_definition_delta(
                &definition.generate_cid().unwrap(),
                &definition,
                &payload,
                &BlockMetadata::normal("", "", "peer", None, false),
            )
            .await
            .unwrap();

        assert!(matches!(outcome, MergeOutcome::Merged), "{outcome:?}");
        assert_eq!(flags(&db).await, [false, false]);
        assert_a_later_patch_is_accepted(&db).await;
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.docid_bitmap.sync")]
fn a_governed_initial_definition_takes_the_flag_of_the_root_held_here() {
    workers::block_on(async {
        let store = Arc::new(RegolithStore::in_memory().unwrap());
        let db = Arc::new(DB::from_arc(store.clone()).unwrap());
        db.add_collection(
            &RequestContext::ambient(),
            r#"type Users @governed(root: "root-a") @docIDBitmap { name: String }"#,
        )
        .await
        .unwrap();
        let blocks = Arc::new(DefraBlockstore::new(store, false));
        let held = db.get_collection("Users").unwrap().unwrap();
        let root = held.schema().collection_id.clone();

        // The peer's initial version of the same root, under a policy.
        let held_cid: Cid = held.version_id().parse().unwrap();
        let bytes = blocks.get(&held_cid).await.unwrap().unwrap();
        let mut definition = Block::from_dag_cbor(&bytes).unwrap();
        assert!(definition
            .heads
            .as_ref()
            .is_none_or(|heads| heads.is_empty()));
        let CrdtDelta::CollectionDefinition(payload) = &mut definition.delta else {
            panic!("definition block");
        };
        payload.policy_cid = Some(
            schema::generate_policy_cid(&schema::PolicyDescription::new("policy-users", "users"))
                .unwrap(),
        );
        let payload = payload.clone();
        let cid = definition.generate_cid().unwrap();
        assert_ne!(cid, held_cid);

        let outcome = DbMergeHandler::new(db.clone(), blocks)
            .process_collection_definition_delta(
                &cid,
                &definition,
                &payload,
                &BlockMetadata::normal("", "", "peer", None, false),
            )
            .await
            .unwrap();
        assert!(matches!(outcome, MergeOutcome::Merged), "{outcome:?}");

        assert_eq!(flags(&db).await, [true, true]);
        assert!(db
            .get_all_collection_versions()
            .await
            .unwrap()
            .iter()
            .filter(|v| v.name == "Users")
            .all(|v| v.collection_id == root));
        assert_a_later_patch_is_accepted(&db).await;
    })
    .unwrap()
}
