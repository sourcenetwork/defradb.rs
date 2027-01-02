//! The receive gate's verdict on a direct view push, against a node's own
//! generations (`defra.view.sync.push.refusal`,
//! `defra.view.sync.admission.maintained_refusal`, `ViewEligibilityRule`'s
//! `receive`): a node every live generation of which maintains the view
//! refuses every push of it with `ViewMaintainedHere`, one of a version it
//! already holds as a head included, and a view-only generation takes it.

use std::sync::Arc;

use cid::Cid;
use db::{ViewVersionSender, WrittenVersions, DB};
use document::Document;
use query::mutator::DocMutator;
use regolith::sync::SegQueue;
use schema::CollectionVersion;
use storage::RegolithStore;
use views::generation::{Generation, GenerationRecord};
use views::role::ViewRole;
use views::sync::Verdict;

const USERS: &str = "type Users { name: String }";

/// Keeps every version the node writes.
#[derive(Default)]
struct Kept(SegQueue<WrittenVersions>);

impl ViewVersionSender for Kept {
    fn versions_written(&self, written: WrittenVersions) {
        self.0.push(written);
    }
}

/// A node maintaining a Single view over its users John and Fred, and the
/// versions its build wrote.
async fn maintainer() -> (Arc<DB>, CollectionVersion, Vec<WrittenVersions>) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let kept = Arc::new(Kept::default());
    db.set_view_version_sender(kept.clone());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    for name in ["John", "Fred"] {
        let mut doc = Document::new(schema.clone());
        doc.set("name", name).unwrap();
        db::AutoCommitMutator::new(Arc::clone(&db))
            .create("Users", doc)
            .await
            .unwrap();
    }
    let view = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    let mut written = Vec::new();
    while let Some(versions) = kept.0.pop() {
        written.push(versions);
    }
    (db, view, written)
}

async fn verdict(db: &DB, view: &CollectionVersion, written: &WrittenVersions) -> Verdict {
    let definition = Cid::try_from(view.version_id.as_str()).unwrap();
    let blocks = db
        .view_version_blocks(&written.versions[0], usize::MAX)
        .await
        .unwrap()
        .expect("a written version is stored");
    db.view_push_arrival(&view.collection_id, definition, blocks)
        .await
        .unwrap()
        .verdict
}

#[test]
#[mantra_macros::req_test("defra.view.sync.push.refusal")]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn a_maintaining_node_refuses_a_push_of_a_version_it_holds_as_a_head() {
    workers::block_on(async {
        let (db, view, written) = maintainer().await;
        let own = written
            .iter()
            .find(|written| !written.versions.is_empty())
            .expect("the build wrote versions");
        assert_eq!(own.definition.to_string(), view.version_id);
        assert_eq!(verdict(&db, &view, own).await, Verdict::MaintainedHere);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn a_push_goes_to_the_view_only_generation_of_a_node_changing_role() {
    workers::block_on(async {
        let (db, view, written) = maintainer().await;
        let own = written
            .iter()
            .find(|written| !written.versions.is_empty())
            .expect("the build wrote versions");
        let generation = |id, role| Generation {
            id,
            version_id: view.version_id.clone(),
            role,
            sources: Vec::new(),
        };
        for (record, expected) in [
            (
                GenerationRecord {
                    serving: Some(generation(1, ViewRole::ViewOnly)),
                    building: Some(generation(2, ViewRole::Maintains)),
                    ..Default::default()
                },
                Verdict::Take,
            ),
            (
                GenerationRecord {
                    serving: Some(generation(1, ViewRole::Maintains)),
                    building: Some(generation(2, ViewRole::Maintains)),
                    ..Default::default()
                },
                Verdict::MaintainedHere,
            ),
        ] {
            let txn = db.new_txn(false).await.unwrap();
            views::generation::write_record(&txn.headstore().unwrap(), view.root_id, &record)
                .await
                .unwrap();
            txn.commit().await.unwrap();
            assert_eq!(verdict(&db, &view, own).await, expected, "{record:?}");
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_view_status_and_send_gate_agree() {
    workers::block_on(async {
        for (source, view, reason) in [
            (
                USERS,
                "type UserView @local @storage(mode: Materialized) { name: String }",
                "UserView",
            ),
            (
                "type Users @local { name: String }",
                "type UserView @storage(mode: Materialized) { name: String }",
                "Users",
            ),
        ] {
            let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
            let context = defra_core::RequestContext::ambient();
            db.add_collection(&context, source).await.unwrap();
            let version = db::DbTransactionRegistry::new(Arc::clone(&db))
                .add_view(
                    &context,
                    "Users { name }",
                    view,
                    None,
                    query::QueryLimits::default(),
                )
                .await
                .unwrap()
                .remove(0);
            let status = db.view_sync_status("UserView").await.unwrap().unwrap();
            assert!(!status.eligible);
            assert_eq!(
                status.reason,
                format!("collection is local-only. Name: {reason}")
            );
            assert!(!db
                .view_versions_send(&version.collection_id, &version.version_id)
                .await
                .unwrap());
        }
    })
    .unwrap();
}
