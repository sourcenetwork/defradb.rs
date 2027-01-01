//! A refresh waiting on a view-only peer's switch returns whatever ends the
//! switch: the view's deletion or deactivation, a truncate, or the database
//! closing (`defra.view.refresh`, `proofs/tla/ViewSwitchWait.tla`).

use std::future::Future;
use std::sync::Arc;

use db::{CollectionSelector, DB};
use defra_core::RequestContext;
use schema::CollectionVersion;
use storage::RegolithStore;

/// A node holding a view and no longer the collection it reads, so each of
/// its refreshes is a pull no peer answers.
async fn view_only_node() -> (Arc<DB>, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    let context = RequestContext::ambient();
    db.add_collection(&context, "type Users { name: String }")
        .await
        .unwrap();
    let view = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &context,
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    db.delete_collection("Users").await.unwrap();
    (db, view)
}

/// What a refresh that waits on the view's switch returns once `ending` ran.
async fn refresh_ended_by<F>(db: &Arc<DB>, view: &CollectionVersion, ending: F) -> String
where
    F: Future<Output = ()>,
{
    let refresh = db.refresh_views(CollectionSelector::default());
    let end = async {
        while db
            .running_view_switch(view.root_id)
            .await
            .unwrap()
            .is_none()
        {
            workers::yield_now().await;
        }
        ending.await;
    };
    let (refreshed, ()) = futures::join!(refresh, end);
    refreshed.unwrap_err().to_string()
}

#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn deleting_a_view_fails_the_refresh_waiting_on_its_switch() {
    workers::block_on(async {
        let (db, view) = view_only_node().await;
        let error = refresh_ended_by(&db, &view, async {
            db.delete_collection("UserView").await.unwrap();
        })
        .await;
        assert!(error.contains("the view was deleted"), "{error}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn deleting_a_views_versions_fails_the_refresh_waiting_on_its_switch() {
    workers::block_on(async {
        let (db, view) = view_only_node().await;
        let error = refresh_ended_by(&db, &view, async {
            db.delete_collections(vec!["UserView".into()], false)
                .await
                .unwrap();
        })
        .await;
        assert!(error.contains("the view was deleted"), "{error}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn deactivating_a_view_fails_the_refresh_waiting_on_its_switch() {
    workers::block_on(async {
        let (db, view) = view_only_node().await;
        let error = refresh_ended_by(&db, &view, async {
            db.patch_collection(
                &RequestContext::ambient(),
                r#"[{"op":"replace","path":"/UserView/IsActive","value":false}]"#,
                None,
            )
            .await
            .unwrap();
        })
        .await;
        assert!(error.contains("the view was deactivated"), "{error}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn truncating_a_view_fails_the_refresh_waiting_on_its_switch() {
    workers::block_on(async {
        let (db, view) = view_only_node().await;
        let error = refresh_ended_by(&db, &view, async {
            db.truncate_collection_as(&RequestContext::ambient(), "UserView", None)
                .await
                .unwrap();
        })
        .await;
        assert!(error.contains("the view was truncated"), "{error}");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.refresh")]
fn closing_the_database_ends_a_refresh_waiting_on_a_switch() {
    workers::block_on(async {
        let (db, view) = view_only_node().await;
        let error = refresh_ended_by(&db, &view, async {
            db.close().await.unwrap();
        })
        .await;
        assert!(error.contains("database is closed"), "{error}");
    })
    .unwrap();
}
