//! What ends a block backup stream before its file does, and what a caller
//! that leaves leaves behind: an export's snapshot is released, an import's
//! file is no whole one, and a cut export is an error.

use defra_p2p_adapter::rpc::BackupExportRequest;
use futures::{stream, StreamExt};
use query::txn::WriteOutcome;
use regolith::sync::Event;
use std::convert::Infallible;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use super::peer_backup::{export, noise, pieces, read_all, serving, users};
use super::peer_streams::{plain, refused, within};
use super::*;
use crate::export_stop_tests::{stopped_where_held, Watch};

const EXPIRED: &str = "auth token has expired";

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_whose_caller_leaves_releases_its_snapshot() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let watch = Watch::holding(0);
            let (target, caller) = (serving(None, Some(&watch)).await, plain(true).await);
            target.add(&users(0..3)).await;
            let client = target.client(&caller, &target.owner, 600);
            let export = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            within("the export's check", watch.held.wait()).await;
            drop(export);
            stopped_where_held(&watch, 1, 0).await;
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_ends_when_access_control_goes_off_and_releases_its_snapshot() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let watch = Watch::holding(0);
            let (target, caller) = (serving(None, Some(&watch)).await, plain(true).await);
            target.add(&users(0..3)).await;
            let client = target.client(&caller, &target.owner, 600);
            let mut export = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            within("the export's check", watch.held.wait()).await;
            let owner = identity::Did::new(target.owner.did.clone()).unwrap();
            let caller_id = db::NacCaller {
                identity: Some(owner),
                ..Default::default()
            };
            target
                .node
                .nac_manager()
                .disable_as(&caller_id)
                .await
                .unwrap();
            let ended = within("the end", export.next()).await;
            let failure = refused(ended.unwrap().unwrap_err());
            assert_eq!(failure.message, defra_core::P2P_API_REFUSED);
            assert!(within("the end after the error", export.next())
                .await
                .is_none());
            stopped_where_held(&watch, 1, 0).await;
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_ends_with_its_token_and_releases_its_snapshot() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let watch = Watch::holding(0);
            let (target, caller) = (serving(None, Some(&watch)).await, plain(true).await);
            target.add(&users(0..3)).await;
            let client = target.client(&caller, &target.owner, 4);
            let mut export = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            within("the export's check", watch.held.wait()).await;
            let ended = within("the end", export.next()).await;
            assert_eq!(refused(ended.unwrap().unwrap_err()).message, EXPIRED);
            stopped_where_held(&watch, 1, 0).await;
            caller.shutdown().await.unwrap();
            target.node.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_import_ends_with_its_token_or_access_control_and_says_a_piece_was_sent() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, to, caller) = (
                serving(None, None).await,
                serving(None, None).await,
                plain(true).await,
            );
            // A file much larger than what the transport holds of a stream the
            // target does not read, so once the caller has handed most of it
            // over, the target has taken pieces of it. The target has no signal
            // for that, and a document is not merged before the import ends.
            from.add(&users(0..3)).await;
            for seed in 0..12 {
                from.add(&[noise(seed, 3 << 20)]).await;
            }
            let file = export(
                &from.client(&caller, &from.owner, 600),
                BackupExportRequest::default(),
            )
            .await;
            let most = file[..file.len() / 10 * 9].to_vec();
            let stalled = |handed: Arc<Event>| {
                let waiting = stream::once(async move {
                    handed.set();
                    std::future::pending::<Result<Vec<u8>, Infallible>>().await
                });
                pieces(&most, 1 << 16).chain(waiting)
            };

            let short = to.client(&caller, &to.owner, 4);
            let ended = within(
                "the end",
                short.import_backup(None, stalled(Arc::default())),
            )
            .await;
            let failure = refused(ended.unwrap_err());
            assert_eq!((failure.status, failure.message.as_str()), (403, EXPIRED));
            assert_eq!(failure.outcome, Some(WriteOutcome::Indeterminate));

            let long = to.client(&caller, &to.owner, 600);
            let owner = identity::Did::new(to.owner.did.clone()).unwrap();
            let caller_id = db::NacCaller {
                identity: Some(owner),
                ..Default::default()
            };
            let handed = Arc::new(Event::default());
            let importing = long.import_backup(None, stalled(Arc::clone(&handed)));
            let disabling = async {
                within("most of the file handed over", handed.wait()).await;
                to.node.nac_manager().disable_as(&caller_id).await.unwrap();
            };
            let (ended, ()) = within("the end", futures::future::join(importing, disabling)).await;
            let failure = refused(ended.unwrap_err());
            assert_eq!(failure.message, defra_core::P2P_API_REFUSED);
            assert_eq!(failure.outcome, Some(WriteOutcome::Indeterminate));

            // What the cut left is not a recorded backup: the whole file imports.
            to.node
                .nac_manager()
                .re_enable_as(&caller_id)
                .await
                .unwrap();
            within(
                "the whole file",
                long.import_backup(None, pieces(&file, 1 << 16)),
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
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.ends")]
fn an_export_cut_by_a_stopping_node_is_an_error_and_never_a_shorter_file() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (target, caller) = (serving(None, None).await, plain(true).await);
            // A file much larger than what the stream holds of what its caller
            // does not read, so while the caller has read one piece the export
            // is still part way through it.
            for seed in 0..12 {
                target.add(&[noise(seed, 3 << 20)]).await;
            }
            let client = target.client(&caller, &target.owner, 600);
            let mut export = client
                .export_backup(BackupExportRequest::default())
                .await
                .unwrap();
            let first = within("the first piece", export.next()).await;
            assert!(
                matches!(&first, Some(Ok(piece)) if !piece.is_empty()),
                "{first:?}"
            );
            let stopping = target.node.shutdown();
            let reading = async {
                loop {
                    match export.next().await {
                        Some(Ok(_)) => continue,
                        other => return other,
                    }
                }
            };
            let (stopped, last) = within("the cut", futures::future::join(stopping, reading)).await;
            stopped.unwrap();
            assert!(
                matches!(last, Some(Err(_))),
                "the export ended whole: {last:?}"
            );
            caller.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.backup.export")]
fn an_incremental_export_onto_its_parent_restores_what_changed() {
    edge::testing::edge()
        .block_on(async {
            let _serial = crate::tests::SIGNING_STORE_GUARD.lock().await;
            let (from, to, caller) = (
                serving(None, None).await,
                serving(None, None).await,
                plain(true).await,
            );
            from.add(&users(0..3)).await;
            let reading = from.client(&caller, &from.owner, 600);
            let full = export(&reading, BackupExportRequest::default()).await;
            from.add(&users(3..5)).await;

            let directory = tempfile::tempdir().unwrap();
            let parent = directory.path().join("full.car");
            std::fs::write(&parent, &full).unwrap();
            let body = chain_body(&parent, serde_json::json!({}), 1).await;
            let mut chained = within(
                "the export",
                reading.export_backup_chain(pieces(&body, 100)),
            )
            .await
            .unwrap();
            let incremental = read_all(&mut chained).await;
            assert!(!incremental.is_empty());

            let writing = to.client(&caller, &to.owner, 600);
            for file in [&full, &incremental] {
                within(
                    "the import",
                    writing.import_backup(None, pieces(file, 1 << 16)),
                )
                .await
                .unwrap();
            }
            assert_eq!(to.names().await, from.names().await);

            // A chain the caller cannot export with is not read: the refusal reaches it while it sends.
            const PIECES: usize = 1 << 12;
            let taken = Arc::new(AtomicUsize::new(0));
            let counted = Arc::clone(&taken);
            let endless = stream::repeat_with(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                Ok::<_, Infallible>(vec![0u8; 1 << 16])
            })
            .take(PIECES);
            let error = within(
                "the refusal",
                reading_without_permission(&from, &caller, endless),
            )
            .await;
            assert!(
                taken.load(Ordering::SeqCst) < PIECES,
                "the whole chain was read before the refusal"
            );
            assert_eq!(
                error.message,
                "not authorized to perform operation. Permission: backup-export"
            );
            caller.shutdown().await.unwrap();
            from.node.shutdown().await.unwrap();
            to.node.shutdown().await.unwrap();
        })
        .unwrap()
}

async fn reading_without_permission(
    from: &super::peer_backup::Serving,
    caller: &Node,
    body: impl futures::Stream<Item = Result<Vec<u8>, Infallible>>,
) -> defra_p2p_adapter::rpc::frame::Failure {
    let stranger = super::peer_streams::owner();
    let client = from.client(caller, &stranger, 600);
    refused(
        client
            .export_backup_chain(body)
            .await
            .err()
            .expect("a chain without permission"),
    )
}

/// The body an incremental export of `request` on top of `parent` sends, with
/// the parent named `names` times in its request.
pub(super) async fn chain_body(
    parent: &std::path::Path,
    request: serde_json::Value,
    names: usize,
) -> Vec<u8> {
    chain_body_of(parent, request, |headers| {
        std::iter::repeat_n(headers, names).flatten().collect()
    })
    .await
}

/// The parent headers a chain request names, made from the ones its parent has.
pub(super) trait ParentsOf:
    FnOnce(Vec<db::backup::ParentHeader>) -> Vec<db::backup::ParentHeader>
{
}

impl<Make> ParentsOf for Make where
    Make: FnOnce(Vec<db::backup::ParentHeader>) -> Vec<db::backup::ParentHeader>
{
}

/// The same, with the parent headers the request names as `parents` makes
/// them from the one `parent` has.
pub(super) async fn chain_body_of(
    parent: &std::path::Path,
    request: serde_json::Value,
    parents: impl ParentsOf,
) -> Vec<u8> {
    let chain = db::backup::read_chain(&[parent.to_path_buf()], None, None)
        .await
        .unwrap();
    let headers = chain.headers.iter().map(db::backup::ParentHeader::from);
    let request = db::backup::ChainRequest {
        request,
        parents: parents(headers.collect()),
    };
    let mut spool = db::backup::ChainSpool::temp().await.unwrap();
    db::backup::write_request(&mut spool, &serde_json::to_vec(&request).unwrap())
        .await
        .unwrap();
    for source in &chain.sources {
        db::backup::write_source(source.as_ref(), &mut spool)
            .await
            .unwrap();
    }
    db::backup::write_end(&mut spool).await.unwrap();
    let length = spool.file().metadata().await.unwrap().len();
    let (read, body) = spool
        .file()
        .read_at_owned(Vec::with_capacity(length as usize), 0)
        .await;
    assert_eq!(read.unwrap() as u64, length);
    body
}
