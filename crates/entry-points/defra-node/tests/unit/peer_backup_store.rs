//! The store backups of a node with a store on disk, run from a peer.

use defra_p2p_adapter::rpc::frame::{Failure, Operation};
use defra_p2p_adapter::rpc::StoreBackupOperation;

use super::peer_schema::{run, service};
use super::peer_streams::{plain, within};
use super::*;

/// A development node, which serves peers without node access control, with a
/// store and a backup directory on disk.
async fn on_disk(root: &std::path::Path) -> Node {
    Node::builder()
        .data_path(root.join("data"))
        .with_backup_dir(root.join("backups"))
        .with_development(true)
        .with_pinc(test_p2p_config())
        .build()
        .await
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
fn a_peer_creates_lists_and_purges_the_store_backups_of_a_node() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let root = tempfile::tempdir().unwrap();
            let (target, caller) = (on_disk(root.path()).await, plain(true).await);
            let address = wait_for_listen_addr(&target).await;
            let client = caller.peer_client(&address, None).unwrap();
            for _ in 0..3 {
                within("a store backup", client.create_store_backup())
                    .await
                    .unwrap();
            }
            let listed = within("the list", client.list_store_backups())
                .await
                .unwrap();
            assert_eq!(listed.len(), 3);
            assert_eq!(listed, target.list_store_backups().await.unwrap());

            within("the purge", client.purge_store_backups(1))
                .await
                .unwrap();
            let kept = within("the list", client.list_store_backups())
                .await
                .unwrap();
            assert_eq!(kept, listed[2..]);
            caller.shutdown().await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.store")]
fn a_store_backup_that_names_a_transaction_is_refused_before_the_core_is_asked() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let root = tempfile::tempdir().unwrap();
            let target = on_disk(root.path()).await;
            let service = service(&target);
            let refused = Failure::new(400, db::client::serve::STORE_BACKUP_IN_TRANSACTION);
            for operation in [
                StoreBackupOperation::Create,
                StoreBackupOperation::List,
                StoreBackupOperation::Purge { keep: 0 },
            ] {
                let operation = Operation::StoreBackup(operation);
                let answer = run(&service, &operation, Some("a transaction".to_owned())).await;
                assert_eq!(answer.unwrap_err(), refused, "{operation:?}");
            }
            // An empty name is no transaction, as the HTTP header is.
            let listing = Operation::StoreBackup(StoreBackupOperation::List);
            run(&service, &listing, Some(String::new())).await.unwrap();
            target.shutdown().await.unwrap();
        })
        .unwrap()
}
