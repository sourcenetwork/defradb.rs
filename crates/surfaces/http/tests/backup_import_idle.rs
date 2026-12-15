//! A backup import whose upload stops sending is ended once the request
//! timeout passes without a piece, and lets go of its turn: what a refused
//! import left becomes the orphan sweep's again (`defra.backup.car.import`,
//! `defra.orphan_gc.import`).

use std::convert::Infallible;
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{Request, StatusCode};
use db::{DbClient, DbTransactionRegistry, DB};
use defra_core::block::generate_cid_from_bytes;
use defra_http::{MockQueryExecutor, Server, ServerConfig};
use query::QueryLimits;
use storage::corekv::Key;
use storage::keys::blockstore::ToMergeIndexKey;
use storage::stores::blockstore::import_marker_value;
use storage::RegolithStore;
use tower::ServiceExt;

/// The first bytes of a backup file, the zstd frame's magic: the import
/// waits for the rest.
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// Longer than the request timeout and the import's ending take.
const BOUND: Duration = Duration::from_secs(30);

/// A node in development mode, the only one that imports without node
/// access control, holding one block an earlier, refused import stored and
/// tagged as its own.
async fn node_with_a_refused_imports_block() -> Arc<DB<RegolithStore>> {
    let store = Arc::new(RegolithStore::in_memory().unwrap());
    let database = Arc::new(
        DB::open_from_arc_with_options(store, db::DbOptions::new().with_development(true))
            .await
            .unwrap(),
    );
    let block = generate_cid_from_bytes(b"left by a refused import").unwrap();
    let txn = database.new_txn(false).await.unwrap();
    let blockstore = txn.blockstore().unwrap();
    blockstore
        .set(&block.to_bytes(), b"left by a refused import")
        .await
        .unwrap();
    blockstore
        .set(
            &ToMergeIndexKey::new(block).bytes(),
            &import_marker_value(0),
        )
        .await
        .unwrap();
    drop(blockstore);
    txn.commit().await.unwrap();
    database
}

async fn reclaimed(database: &Arc<DB<RegolithStore>>) -> usize {
    database
        .reclaim_orphan_blocks(u64::MAX, None, 100, &AtomicBool::new(false))
        .await
        .unwrap()
        .reclaimed
}

#[test]
#[mantra_macros::req_test("defra.backup.car.import")]
fn an_import_whose_upload_stalls_ends_and_lets_go_of_its_turn() {
    edge::testing::edge()
        .block_on(async {
            let database = node_with_a_refused_imports_block().await;
            let document_acp: Arc<dyn acp::DocumentACP> = Arc::new(acp::ZanzibarDocumentACP::new(
                Arc::new(acp::PersistentZanzibarStore::from_store(Arc::new(
                    RegolithStore::in_memory().unwrap(),
                ))),
            ));
            let client = DbClient::new(
                Arc::new(DbTransactionRegistry::new(Arc::clone(&database))),
                document_acp,
                QueryLimits::default(),
            );
            let router = Server::with_config(
                MockQueryExecutor::new(),
                ServerConfig {
                    request_timeout: 1,
                    ..ServerConfig::default()
                },
                edge::testing::edge(),
            )
            .with_client_arc(Arc::new(client))
            .router()
            .unwrap();

            let stalled = async_stream::stream! {
                yield Ok::<_, Infallible>(Bytes::from_static(&ZSTD_MAGIC));
                std::future::pending::<()>().await;
            };
            let request = Request::post("/api/v0/backup/import")
                .header("content-type", "application/vnd.ipld.car+zstd")
                .body(Body::from_stream(stalled))
                .unwrap();
            let response = nuclei::time::timeout(BOUND, router.oneshot(request))
                .await
                .expect("an upload that stops sending is ended")
                .unwrap();
            assert_eq!(response.status(), StatusCode::REQUEST_TIMEOUT);

            // The import ends on its own task once its upload is dropped.
            let deadline = std::time::Instant::now() + BOUND;
            while reclaimed(&database).await == 0 {
                assert!(
                    std::time::Instant::now() < deadline,
                    "the stalled import still holds its turn"
                );
                nuclei::time::sleep(Duration::from_millis(50)).await;
            }
        })
        .unwrap();
}
