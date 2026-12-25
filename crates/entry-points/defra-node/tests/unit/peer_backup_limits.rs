//! What a peer is refused when it exports or imports a backup over P2P: the
//! size bounds, the permission and node access control, and the request
//! fields HTTP does not take. Every wait has a deadline and none sleeps.

use std::convert::Infallible;

use acp::nac::NodePermission;
use defra_p2p_adapter::rpc::{BackupExportRequest, RpcClient};
use futures::{stream, StreamExt};
use query::txn::WriteOutcome;

use super::peer_backup::{export, limited, pieces, serving, users};
use super::peer_streams::{nac_off, owner, plain, refused, within};
use super::*;

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
#[mantra_macros::req_test("defra.backup.car.import.size")]
fn an_upload_is_bounded_as_an_http_upload_is() {
    const CAP: u64 = 100_000;
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, caller) = (serving(None, None).await, plain(true).await);
            from.add(&users(0..4)).await;
            let file = export(
                &from.client(&caller, &from.owner, 600),
                BackupExportRequest::default(),
            )
            .await;
            let length = file.len() as u64;
            assert!(length < CAP);
            let to = serving(Some(limited(CAP, 1)), None).await;
            let client = to.client(&caller, &to.owner, 600);
            let upload = |length: Option<u64>, bytes: &[u8]| {
                let (client, bytes) = (client.clone(), bytes.to_vec());
                async move {
                    let sent = stream::iter([Ok::<_, Infallible>(bytes)]);
                    refused(
                        within("the refusal", client.import_backup(length, sent))
                            .await
                            .unwrap_err(),
                    )
                }
            };
            let missing = upload(None, &file).await;
            assert_eq!(
                (missing.status, missing.message.as_str()),
                (
                    411,
                    "backup import needs a Content-Length when max_backup_size is set"
                )
            );
            let over = upload(Some(CAP * 2), &file).await;
            assert_eq!(
                (over.status, over.message.as_str()),
                (413, "backup is larger than max_backup_size: 100000 bytes")
            );
            assert_eq!(over.outcome, Some(WriteOutcome::Aborted));
            let more = upload(Some(100), &file[..200]).await;
            assert_eq!(more.status, 400);
            assert!(
                more.message
                    .ends_with("more than the 100 bytes it declared"),
                "{more:?}"
            );
            assert_eq!(more.outcome, Some(WriteOutcome::Aborted), "{more:?}");
            assert!(
                to.names().await.is_empty(),
                "an upload refused before its first piece restored nothing"
            );
            let declared = length + 1000;
            let less = upload(Some(declared), &file).await;
            assert_eq!(less.status, 400);
            let ended = format!("ended after {length} of the {declared} bytes it declared");
            assert!(less.message.ends_with(&ended), "{less:?}");
            assert_eq!(less.outcome, Some(WriteOutcome::Indeterminate), "{less:?}");

            // A caller that stops sending is told after the idle limit.
            let stalled = stream::iter([Ok::<_, Infallible>(file[..file.len() / 2].to_vec())])
                .chain(stream::pending());
            let idle = refused(
                within(
                    "the idle refusal",
                    client.import_backup(Some(length), stalled),
                )
                .await
                .unwrap_err(),
            );
            assert_eq!(
                (idle.status, idle.message.as_str()),
                (408, "backup upload sent nothing for 1 s")
            );
            assert_eq!(idle.outcome, Some(WriteOutcome::Indeterminate));

            // Under the cap, an upload that declares its length is restored.
            within(
                "the import",
                client.import_backup(Some(length), pieces(&file, 1 << 12)),
            )
            .await
            .unwrap();
            assert_eq!(to.names().await, from.names().await);
            caller.shutdown().await.unwrap();
            from.node.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup")]
fn a_backup_needs_its_permission_and_node_access_control() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (target, caller, stranger) =
                (serving(None, None).await, plain(true).await, owner());
            let client = target.client(&caller, &stranger, 600);
            let export = client.export_backup(BackupExportRequest::default()).await;
            let mut export = export.unwrap();
            let denied = refused(
                within("the refusal", export.next())
                    .await
                    .unwrap()
                    .unwrap_err(),
            );
            assert_eq!(
                denied.message,
                "not authorized to perform operation. Permission: backup-export"
            );
            let import = within(
                "the refusal",
                client.import_backup(None, stream::iter([Ok::<_, Infallible>(vec![1u8])])),
            )
            .await;
            let denied = refused(import.unwrap_err());
            assert_eq!(
                denied.message,
                "not authorized to perform operation. Permission: backup-import"
            );

            // Each permission comes alone.
            let did = identity::Did::new(stranger.did.clone()).unwrap();
            let owner = identity::Did::new(target.owner.did.clone()).unwrap();
            let manager = target.node.nac_manager();
            manager
                .add_permission_grant(&owner, &did, NodePermission::BackupExport)
                .await
                .unwrap();
            export_ok(&client).await;
            let import = within(
                "the refusal",
                client.import_backup(None, stream::iter([Ok::<_, Infallible>(vec![1u8])])),
            )
            .await;
            assert_eq!(
                refused(import.unwrap_err()).message,
                "not authorized to perform operation. Permission: backup-import"
            );

            // With node access control off, only a development node serves.
            let off = plain(false).await;
            let address = wait_for_listen_addr(&off).await;
            let client = caller.peer_client(&address, None).unwrap();
            let mut export = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            assert_eq!(
                refused(
                    within("the refusal", export.next())
                        .await
                        .unwrap()
                        .unwrap_err()
                ),
                nac_off()
            );
            let import = client.import_backup(None, stream::iter([Ok::<_, Infallible>(vec![1u8])]));
            assert_eq!(
                refused(within("the refusal", import).await.unwrap_err()).message,
                nac_off().message
            );
            off.shutdown().await.unwrap();
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

async fn export_ok(client: &RpcClient) {
    let file = export(client, BackupExportRequest::default()).await;
    assert!(!file.is_empty());
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
fn an_export_refuses_what_the_http_export_refuses() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (target, caller) = (serving(None, None).await, plain(true).await);
            let client = target.client(&caller, &target.owner, 600);
            let refusal = |request: BackupExportRequest| {
                let client = client.clone();
                async move {
                    let mut export = client.export_backup(request).await.unwrap();
                    refused(
                        within("the refusal", export.next())
                            .await
                            .unwrap()
                            .unwrap_err(),
                    )
                }
            };
            let named = |field: &str| BackupExportRequest {
                format: Some(field.to_owned()),
                ..Default::default()
            };
            assert_eq!(
                refusal(named("json")).await.message,
                "unsupported export format: json"
            );
            let collections = vec!["Users".to_owned(); 101];
            let many = BackupExportRequest {
                collections,
                ..Default::default()
            };
            assert_eq!(
                refusal(many).await.message,
                "too many collections specified (max: 100)"
            );
            let unknown = BackupExportRequest {
                collections: vec!["Nobody".into()],
                ..Default::default()
            };
            assert_eq!(refusal(unknown).await.status, 400);
            let parents = BackupExportRequest {
                parents: vec!["a".into()],
                ..Default::default()
            };
            assert_eq!(
                refusal(parents).await.message,
                "an incremental export sends its parent chain in the request body"
            );
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}
