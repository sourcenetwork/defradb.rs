//! What a peer's incremental export is refused for once the parent chain it
//! uploads is read: a list past the operator's limit, wherever the chain holds
//! it, and a chain past the bound on what the node spools. Every wait has a
//! deadline and none sleeps.

use defra_p2p_adapter::rpc::frame::Failure;
use defra_p2p_adapter::rpc::{BackupExportRequest, RpcClient, RpcLimits};

use super::peer_backup::{export, pieces, read_all};
use super::peer_backup_ends::{chain_body, chain_body_of};
use super::peer_backup_places::target;
use super::peer_streams::{plain, refused, within};

/// What an incremental export of `body` is refused with, as it opens or as its
/// first piece is read.
async fn refusal(client: &RpcClient, body: &[u8]) -> Failure {
    let opened = within(
        "the export",
        client.export_backup_chain(pieces(body, 1 << 16)),
    )
    .await;
    match opened {
        Err(error) => refused(error),
        Ok(mut export) => {
            let first = within("the refusal", export.next()).await;
            refused(first.expect("the refusal").unwrap_err())
        }
    }
}

fn list_of(items: usize) -> String {
    format!(
        "a list of {items} items is past the limit of 2 items a call may list \
         (net.p2p_rpc_max_list_items)"
    )
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.limits.list")]
fn an_incremental_export_with_a_list_past_the_limit_is_refused_once_its_chain_is_read() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let target = target(RpcLimits {
                max_list_items: 2,
                ..RpcLimits::default()
            })
            .await;
            target.release();
            let caller = plain(true).await;
            let client = target.client(&caller);
            let full = export(&client, BackupExportRequest::default()).await;
            let directory = tempfile::tempdir().unwrap();
            let parent = directory.path().join("full.car");
            std::fs::write(&parent, &full).unwrap();
            let before = telemetry::p2p_rpc_lists_refused_count();

            // The list is in the request the caller uploads, not in the call.
            let request = serde_json::json!({"collections": ["A", "B", "C"]});
            let body = chain_body(&parent, request, 1).await;
            let failure = refusal(&client, &body).await;
            assert_eq!((failure.status, failure.message), (400, list_of(3)));

            // The parents are in the chain the caller uploads, and are counted.
            let body = chain_body(&parent, serde_json::json!({}), 3).await;
            let failure = refusal(&client, &body).await;
            assert_eq!((failure.status, failure.message), (400, list_of(3)));

            // So are the lists a parent's header holds.
            for inner in [Inner::Parents, Inner::Collections] {
                let body = chain_body_of(&parent, serde_json::json!({}), |mut headers| {
                    let list = vec!["A".to_owned(), "B".to_owned(), "C".to_owned()];
                    match inner {
                        Inner::Parents => headers[0].parents = list,
                        Inner::Collections => headers[0].collections = list,
                    }
                    headers
                })
                .await;
                let failure = refusal(&client, &body).await;
                assert_eq!((failure.status, failure.message), (400, list_of(3)));
            }
            assert_eq!(telemetry::p2p_rpc_lists_refused_count(), before + 4);

            let body = chain_body(&parent, serde_json::json!({}), 1).await;
            let mut chained = within(
                "the export",
                client.export_backup_chain(pieces(&body, 1 << 16)),
            )
            .await
            .unwrap();
            assert!(!read_all(&mut chained).await.is_empty());
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[derive(Clone, Copy)]
enum Inner {
    Parents,
    Collections,
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
fn a_parent_chain_past_the_spool_bound_is_refused_and_counted() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let target = target(RpcLimits {
                chain_spool_bytes: 64,
                ..RpcLimits::default()
            })
            .await;
            target.release();
            let caller = plain(true).await;
            let client = target.client(&caller);
            let full = export(&client, BackupExportRequest::default()).await;
            let directory = tempfile::tempdir().unwrap();
            let parent = directory.path().join("full.car");
            std::fs::write(&parent, &full).unwrap();
            let before = telemetry::p2p_rpc_spools_refused_count();

            let body = chain_body(&parent, serde_json::json!({}), 1).await;
            let failure = refusal(&client, &body).await;
            assert_eq!(
                (failure.status, failure.message.as_str()),
                (413, "backup is larger than max_backup_size: 64 bytes")
            );
            assert!(telemetry::p2p_rpc_spools_refused_count() > before);
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}
