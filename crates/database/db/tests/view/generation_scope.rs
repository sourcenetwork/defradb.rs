//! Every sync path reads the scope of the generation it works on, on top of
//! the active definition's eligibility (`defra.view.sync.eligibility.scope_refusal`,
//! `ViewEligibility`'s `GenOk`): a node serving the output of a definition
//! that is not Single while it builds a Single one answers no pull of that
//! output and takes none into it, and its build still syncs.

use std::sync::Arc;

use db::DB;
use schema::CollectionVersion;
use storage::RegolithStore;
use views::generation::{Generation, GenerationRecord};
use views::role::ViewRole;

const AUTHORS: &str = "type Author { name: String books: [Book] } \
                       type Book { title: String author: Author }";

/// The generation the served output is in.
const SERVED: u64 = 7;

/// The generation the build fills.
const BUILT: u64 = 1 << 40;

/// A node whose view `UserView` was added over authors and their books,
/// grouped by its root document, and whose query was then patched to read
/// authors alone, Single: the rooted definition, now inactive, and the
/// Single one, active.
async fn node() -> (Arc<DB>, CollectionVersion, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), AUTHORS)
        .await
        .unwrap();
    let rooted = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Author { name books { title } }",
            "type UserView @storage(mode: Materialized) { name: String books: [BookOf] } \
             interface BookOf { title: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    let patch = serde_json::json!([{
        "op": "replace",
        "path": "/UserView/Query/Query",
        "value": {"Name": "Author", "Fields": [{"Name": "name"}]}
    }]);
    db.patch_collection(
        &defra_core::RequestContext::ambient(),
        &patch.to_string(),
        None,
    )
    .await
    .unwrap();
    let single = db.require_collection("UserView").unwrap().schema().clone();
    assert_ne!(single.version_id, rooted.version_id);
    (db, rooted, single)
}

/// Writes `view`'s generation record: `serving` served and `building`
/// being built, both view-only, so only their scope decides.
async fn serve(db: &DB, view: &CollectionVersion, serving: &str, building: &str) {
    let generation = |id, version_id: &str| Generation {
        id,
        version_id: version_id.to_owned(),
        role: ViewRole::ViewOnly,
        sources: Vec::new(),
    };
    let record = GenerationRecord {
        serving: Some(generation(SERVED, serving)),
        building: Some(generation(BUILT, building)),
        ..Default::default()
    };
    let txn = db.new_txn(false).await.unwrap();
    {
        let headstore = txn.headstore().unwrap();
        views::generation::write_record(&headstore, view.root_id, &record)
            .await
            .unwrap();
        for generation in [SERVED, BUILT] {
            views::tree::start(&headstore, view.root_id, generation, view.view_storage)
                .await
                .unwrap();
        }
    }
    txn.commit().await.unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.sync.pull.answer_definition")]
fn served_output_that_is_not_single_is_not_answered() {
    workers::block_on(async {
        let (db, rooted, single) = node().await;
        serve(&db, &single, &single.version_id, &single.version_id).await;
        assert!(
            db.view_pull_answer(&single.collection_id)
                .await
                .unwrap()
                .is_some(),
            "a Single served generation is answered"
        );
        serve(&db, &single, &rooted.version_id, &single.version_id).await;
        assert!(db
            .view_pull_answer(&single.collection_id)
            .await
            .unwrap()
            .is_none());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.scope_refusal")]
#[mantra_macros::req_test("defra.view.sync.pull.answer_definition")]
fn a_pull_takes_nothing_into_a_generation_that_is_not_single_and_its_build_still_syncs() {
    workers::block_on(async {
        let (db, rooted, single) = node().await;
        serve(&db, &single, &rooted.version_id, &single.version_id).await;
        assert!(db
            .view_pull_local(single.root_id, rooted.version_id.clone(), None)
            .await
            .unwrap()
            .is_none());
        assert!(db
            .view_pull_local(single.root_id, single.version_id.clone(), None)
            .await
            .unwrap()
            .is_some());
    })
    .unwrap();
}
