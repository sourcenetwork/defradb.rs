//! A backup export whose caller goes away mid-check stops at its next
//! document, whichever way it came in: the task does not walk the rest of
//! the node for nobody.

use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures::future::{select, Either};
use regolith::sync::Event;
use serde_json::json;

use crate::{ExportGate, ExportStep, GateWait, HttpConfig, Node, NodeConfig};

/// Holds the export at its `hold`th pass of the gate (the first is 0) until
/// the caller is gone, counts the passes by step, and hears when its task
/// ends.
#[derive(Default)]
pub(crate) struct Watch {
    hold: usize,
    documents: AtomicUsize,
    pages: AtomicUsize,
    pub(crate) held: Event,
    pub(crate) ended: Event,
}

impl Watch {
    /// A watch that holds the export at its `hold`th pass.
    pub(crate) fn holding(hold: usize) -> Arc<Self> {
        Arc::new(Self {
            hold,
            ..Default::default()
        })
    }
}

impl ExportGate for Watch {
    fn enter<'gate>(&'gate self, step: ExportStep, gone: GateWait<'gate>) -> GateWait<'gate> {
        let at = self.documents.load(Ordering::SeqCst) + self.pages.load(Ordering::SeqCst);
        match step {
            ExportStep::Document => self.documents.fetch_add(1, Ordering::SeqCst),
            ExportStep::HistoryPage => self.pages.fetch_add(1, Ordering::SeqCst),
        };
        let held = at == self.hold;
        if held {
            self.held.set();
        }
        Box::pin(async move {
            if held {
                gone.await;
            }
        })
    }

    fn ended(&self) {
        self.ended.set();
    }
}

/// A node in development mode, the only one that exports without node
/// access control, with three users and `watch` on its exports.
async fn users(watch: &Arc<Watch>, http: Option<HttpConfig>) -> Node {
    users_of("type User { name: String }", 3, watch, http).await
}

/// [`users`], `count` of them, their collection being the one `sdl` adds.
async fn users_of(sdl: &str, count: usize, watch: &Arc<Watch>, http: Option<HttpConfig>) -> Node {
    let mut builder = Node::builder()
        .with_config(NodeConfig {
            edge: Some(edge::testing::edge()),
            development: true,
            ..Default::default()
        })
        .with_backup_export_gate(Arc::clone(watch) as Arc<dyn ExportGate>);
    if let Some(http) = http {
        builder = builder.with_http(http);
    }
    let node = builder.build().await.unwrap();
    node.add_collection(sdl).await.unwrap();
    for n in 0..count {
        let added = node
            .execute_request(query::QueryRequest::new(format!(
                r#"mutation {{ add_User(input: {{name: "User {n}"}}) {{ _docID }} }}"#
            )))
            .await;
        assert!(added.errors.is_empty(), "{:?}", added.errors);
    }
    node
}

/// The task ended without going past the step it was held at: it passed the
/// gate `documents` times before a document and `pages` times before a page
/// of a collection history.
pub(crate) async fn stopped_where_held(watch: &Watch, documents: usize, pages: usize) {
    edge::testing::edge()
        .timeout(Duration::from_secs(10), watch.ended.wait())
        .await
        .expect("the export's task ends once its caller is gone");
    assert_eq!(
        (
            watch.documents.load(Ordering::SeqCst),
            watch.pages.load(Ordering::SeqCst)
        ),
        (documents, pages)
    );
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_http_export_whose_client_hangs_up_mid_check_stops() {
    edge::testing::edge()
        .block_on(async {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let watch = Watch::holding(0);
            let node = users(&watch, Some(HttpConfig::with_listener(listener).unwrap())).await;
            // A raw connection, so hanging up is closing the socket.
            let mut connection = std::net::TcpStream::connect(address).unwrap();
            let body = json!({}).to_string();
            write!(
                connection,
                "POST /api/v0/backup/export HTTP/1.1\r\nHost: {address}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            )
            .unwrap();
            edge::testing::edge()
                .timeout(Duration::from_secs(10), watch.held.wait())
                .await
                .expect("the export reaches its check");
            drop(connection);
            stopped_where_held(&watch, 1, 0).await;
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_embedded_export_dropped_mid_check_stops() {
    edge::testing::edge()
        .block_on(async {
            let watch = Watch::holding(0);
            let node = users(&watch, None).await;
            let scope = node.anonymous();
            let export = scope.export_backup(db::backup::ExportOptions::default());
            match select(Box::pin(export), Box::pin(watch.held.wait())).await {
                Either::Left((answer, _)) => {
                    panic!("the export answered while its check was held: {answer:?}")
                }
                Either::Right(((), export)) => drop(export),
            }
            stopped_where_held(&watch, 1, 0).await;
            node.shutdown().await.unwrap();
        })
        .unwrap();
}

/// The first walk of a `@branchable` collection's history comes before any
/// document is checked, and passes the gate before each page: dropped while
/// held at its second page, the export stops there, without checking a
/// document.
#[test]
#[mantra_macros::req_test("defra.backup.car.export.stream")]
fn an_embedded_export_dropped_mid_collection_walk_stops() {
    edge::testing::edge()
        .block_on(async {
            let watch = Watch::holding(1);
            // A history of more than one page of 64 blocks.
            let node = users_of("type User @branchable { name: String }", 100, &watch, None).await;
            let scope = node.anonymous();
            let export = scope.export_backup(db::backup::ExportOptions::default());
            match select(Box::pin(export), Box::pin(watch.held.wait())).await {
                Either::Left((answer, _)) => {
                    panic!("the export answered while its walk was held: {answer:?}")
                }
                Either::Right(((), export)) => drop(export),
            }
            stopped_where_held(&watch, 0, 2).await;
            node.shutdown().await.unwrap();
        })
        .unwrap();
}
