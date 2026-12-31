//! Block backups over P2P, below the client: what an export sends and an
//! import takes, in pieces, and the refusals that come before and during
//! them. Every wait has a deadline and none sleeps.

use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use defra_p2p_adapter::rpc::{BackupExportRequest, CallError, RpcClient};
use futures::{stream, Stream, StreamExt};
use query::txn::WriteOutcome;
use query::QueryRequest;
use serde_json::json;

use super::peer_streams::{owner, plain, refused, within, Owner};
use super::*;
use crate::export_stop_tests::Watch;
use crate::HttpConfig;

const ADD: &str = "mutation($name: String) { add_Users(input: {name: $name}) { _docID } }";

/// A target that serves under node access control, owned by `owner`.
pub(super) struct Serving {
    pub(super) owner: Owner,
    pub(super) node: Node,
    pub(super) address: String,
}

/// A target with `http` for its limits and `watch` on its exports.
pub(super) async fn serving(http: Option<HttpConfig>, watch: Option<&Arc<Watch>>) -> Serving {
    let owner = owner();
    let mut builder = Node::builder()
        .with_node_identity_did(&owner.did)
        .with_node_acp_owner(&owner.did)
        .with_pinc(test_p2p_config());
    if let Some(http) = http {
        builder = builder.with_http(http);
    }
    if let Some(watch) = watch {
        builder =
            builder.with_backup_export_gate(Arc::clone(watch) as Arc<dyn db::backup::ExportGate>);
    }
    let node = builder.build().await.unwrap();
    node.add_collection("type Users { name: String }")
        .await
        .unwrap();
    let address = wait_for_listen_addr(&node).await;
    Serving {
        owner,
        node,
        address,
    }
}

/// An HTTP server's limits, which a peer's upload is bounded by.
pub(super) fn limited(cap: u64, idle_seconds: u64) -> HttpConfig {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    HttpConfig::with_listener(listener)
        .unwrap()
        .with_max_backup_size(cap)
        .with_request_timeout(std::time::Duration::from_secs(idle_seconds))
}

impl Serving {
    pub(super) fn client(&self, from: &Node, who: &Owner, seconds: u64) -> RpcClient {
        let token = who.token(&self.address, seconds);
        from.peer_client(&self.address, Some(token)).unwrap()
    }

    pub(super) async fn add(&self, names: &[String]) {
        let did = identity::Did::new(self.owner.did.clone()).unwrap();
        for name in names {
            let add = QueryRequest::new(ADD)
                .with_variables(json!({ "name": name }))
                .with_identity(Some(did.clone()));
            let added = self.node.execute_request(add).await;
            assert!(added.errors.is_empty(), "{:?}", added.errors);
        }
    }

    pub(super) async fn names(&self) -> Vec<String> {
        let did = identity::Did::new(self.owner.did.clone()).unwrap();
        let read = QueryRequest::new("query { Users { name } }").with_identity(Some(did));
        let response = self.node.execute_request(read).await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let mut names: Vec<String> = response.data.unwrap()["Users"]
            .as_array()
            .unwrap()
            .iter()
            .map(|user| user["name"].as_str().unwrap().to_owned())
            .collect();
        names.sort();
        names
    }
}

pub(super) fn users(range: std::ops::Range<usize>) -> Vec<String> {
    range.map(|n| format!("user {n}")).collect()
}

/// Text that does not compress, `bytes` of it, so a backup of it is larger
/// than one message.
pub(super) fn noise(seed: u64, bytes: usize) -> String {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64 ^ seed.wrapping_mul(0xff51_afd7_ed55_8ccd);
    let mut text = String::with_capacity(bytes);
    while text.len() < bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        text.push_str(&format!("{state:016x}"));
    }
    text
}

/// The whole backup `client` exports.
pub(super) async fn export(client: &RpcClient, request: BackupExportRequest) -> Vec<u8> {
    let mut export = client.export_backup(request).await.unwrap();
    read_all(&mut export).await
}

pub(super) async fn read_all(export: &mut defra_p2p_adapter::rpc::RpcExport) -> Vec<u8> {
    let mut file = Vec::new();
    loop {
        match within("a piece of the backup", export.next()).await {
            Some(Ok(piece)) => file.extend(piece),
            Some(Err(error)) => panic!("the export failed: {error:?}"),
            None => return file,
        }
    }
}

/// `file` in pieces of `size`.
pub(super) fn pieces(
    file: &[u8],
    size: usize,
) -> impl Stream<Item = Result<Vec<u8>, Infallible>> + Send + 'static {
    let pieces: Vec<_> = file.chunks(size).map(|piece| Ok(piece.to_vec())).collect();
    stream::iter(pieces)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn a_backup_larger_than_a_message_arrives_whole_and_restores_on_another_node() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, to, caller) = (
                serving(None, None).await,
                serving(None, None).await,
                plain(true).await,
            );
            from.add(&users(0..5)).await;
            for seed in 0..12 {
                from.add(&[noise(seed, 3 << 20)]).await;
            }
            let file = export(
                &from.client(&caller, &from.owner, 600),
                BackupExportRequest::default(),
            )
            .await;
            assert!(
                file.len() > defra_p2p_adapter::rpc::frame::MAX_MESSAGE,
                "{} bytes are no more than a message",
                file.len()
            );

            let client = to.client(&caller, &to.owner, 600);
            within(
                "the import",
                client.import_backup(Some(file.len() as u64), pieces(&file, 300_000)),
            )
            .await
            .unwrap();
            assert_eq!(to.names().await, from.names().await);

            // Importing a backup the node recorded changes nothing, and is no error.
            within(
                "the second import",
                client.import_backup(Some(file.len() as u64), pieces(&file, 1 << 20)),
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
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn a_backup_that_ends_before_its_trailer_is_refused_records_nothing_and_runs_again() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, to, caller) = (
                serving(None, None).await,
                serving(None, None).await,
                plain(true).await,
            );
            from.add(&users(0..4)).await;
            let file = export(
                &from.client(&caller, &from.owner, 600),
                BackupExportRequest::default(),
            )
            .await;
            let client = to.client(&caller, &to.owner, 600);

            let cut = &file[..file.len() / 2];
            let error = within("the refusal", client.import_backup(None, pieces(cut, 64)))
                .await
                .unwrap_err();
            let failure = refused(error);
            assert_eq!(failure.status, 400, "{failure:?}");
            assert_eq!(failure.outcome, Some(WriteOutcome::Indeterminate));

            within(
                "the whole file",
                client.import_backup(None, pieces(&file, 64)),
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
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_upload_whose_source_fails_is_a_source_error_and_never_sent_again() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (to, caller) = (serving(None, None).await, plain(true).await);
            let client = to.client(&caller, &to.owner, 600);
            let failing = |first: bool| {
                let head = stream::iter(first.then(|| Ok::<_, String>(vec![1u8; 64])));
                head.chain(stream::iter([Err("the disk went away".to_owned())]))
            };
            let error = within("the end", client.import_backup(None, failing(false)))
                .await
                .unwrap_err();
            assert!(
                matches!(
                    &error,
                    CallError::Source {
                        outcome: Some(WriteOutcome::Aborted),
                        ..
                    }
                ),
                "{error:?}"
            );
            let error = within("the end", client.import_backup(None, failing(true)))
                .await
                .unwrap_err();
            assert!(
                matches!(
                    &error,
                    CallError::Source {
                        outcome: Some(WriteOutcome::Indeterminate),
                        ..
                    }
                ),
                "{error:?}"
            );
            assert!(to.names().await.is_empty());
            caller.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.import")]
fn an_import_refused_midway_tells_a_caller_that_is_still_sending() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (to, caller) = (serving(None, None).await, plain(true).await);
            let client = to.client(&caller, &to.owner, 600);
            let (total, sent) = (4096, Arc::new(AtomicUsize::new(0)));
            let counted = Arc::clone(&sent);
            let junk = stream::iter(0..total).map(move |_| {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok::<_, Infallible>(vec![0u8; 64 << 10])
            });
            let error = within("the refusal", client.import_backup(None, junk))
                .await
                .unwrap_err();
            let failure = refused(error);
            assert_eq!(failure.status, 400, "{failure:?}");
            assert!(
                sent.load(Ordering::SeqCst) < total,
                "the caller sent all {total} pieces before it was told"
            );
            caller.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}
