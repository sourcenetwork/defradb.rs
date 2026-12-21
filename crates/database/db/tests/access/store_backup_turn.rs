//! A store backup's create or purge waits for the node's turn behind the one
//! under way, and asks the node's access control again once it has it: a
//! permission taken away while it waited refuses it.

use std::pin::pin;
use std::sync::Arc;

use acp::PersistentZanzibarStore;
use db::backup::{create_store_backup_as, list_store_backups_as, purge_store_backups_as};
use db::error::Error;
use db::{DbOptions, NacConfig, NacManager, DB};
use defra_core::RequestContext;
use identity::Did;
use storage::{RegolithStore, StoreBackups};

const OWNER: &str = "did:key:z6MkhaXgBZDvotDkL5257faiztiGiC2QtKLGpbnnEGta2doK";
const WRITER: &str = "did:key:z6MkpTHR8VNsBxYAAWHut2Geadd9jSwuBV8xRoAnwWsdvktH";

fn acting(value: &str) -> RequestContext {
    RequestContext::default().with_identity(Some(value.to_string()))
}

#[test]
#[mantra_macros::req_test("defra.backup.store.access")]
fn a_purge_whose_permission_is_revoked_while_it_waits_for_its_turn_is_refused() {
    workers::block_on(async {
        let root = tempfile::tempdir().unwrap();
        let store = Arc::new(RegolithStore::open(root.path().join("data")).unwrap());
        let backups =
            Arc::new(StoreBackups::on_disk(&store, Some(root.path().join("backups"))).unwrap());
        let database = Arc::new(
            DB::from_arc_with_options(
                store.clone(),
                DbOptions::new().with_store_backups(backups.clone()),
            )
            .unwrap(),
        );
        // Node access control kept in the store, as a node keeps it, so the
        // check reads it in the database's own transaction.
        let nac = Arc::new(NacManager::new(
            Arc::new(PersistentZanzibarStore::from_store(store)),
            NacConfig::new().with_enabled(),
        ));
        nac.initialize(Some(&Did::new(OWNER).unwrap()))
            .await
            .unwrap();
        database.set_nac_manager(nac);
        database
            .add_nac_actor_relationship_as(&acting(OWNER), "backup-store", WRITER)
            .await
            .unwrap();
        create_store_backup_as(&acting(WRITER), &database)
            .await
            .unwrap();

        let turn = backups.turn().await.unwrap();
        let writer = acting(WRITER);
        let mut purge = pin!(purge_store_backups_as(&writer, &database, 0));
        assert!(
            futures::poll!(purge.as_mut()).is_pending(),
            "the purge waits for the turn another holds"
        );
        database
            .delete_nac_actor_relationship_as(&acting(OWNER), "backup-store", WRITER)
            .await
            .unwrap();
        drop(turn);

        let refused = purge.await.unwrap_err();
        assert!(
            matches!(refused, Error::NotAuthorized { .. }),
            "{refused:?}"
        );
        let listed = list_store_backups_as(&acting(OWNER), &database)
            .await
            .unwrap();
        assert_eq!(listed.iter().map(|b| b.id()).collect::<Vec<_>>(), [1]);
    })
    .unwrap();
}
