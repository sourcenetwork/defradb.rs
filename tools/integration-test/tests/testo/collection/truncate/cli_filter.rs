//! Exercise the raw flag, including values a typed Testo filter cannot carry.
use axum::{
    body::Bytes,
    http::{Method, Uri},
    Router,
};
use clap::{Args, FromArgMatches};
use cli::commands::client::{ClientContext, CollectionArgs};
use regolith::sync::ArrayQueue;
use serde_json::{json, Value};
use std::sync::Arc;

#[test]
#[mantra_macros::req_test("defra.collection.truncate.cli_filter")]
fn only_omitting_the_filter_sends_a_bodyless_truncate() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let requests = Arc::new(ArrayQueue::new(1));
        let record = requests.clone();
        let router =
            Router::new().fallback(move |method: Method, uri: Uri, body: Bytes| async move {
                record.push((method, uri, body)).unwrap();
                "{}"
            });
        let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let ctx = ClientContext {
            url: format!("http://{}", listener.get_ref().local_addr().unwrap()),
            auth_token: None,
            identity_key_bytes: None,
            authorized_account: None,
            tx_id: None,
            verbose: false,
            edge: edge.clone(),
        };
        let _server = nuclei::spawn(net::server::serve(listener, None, router, edge.clone()));
        for filter in [
            Some(""),
            Some("  "),
            Some("bad"),
            Some("null"),
            None,
            Some(r#"{"name":{"_eq":"Ada"}}"#),
            Some("[]"),
            Some("1"),
        ] {
            let mut args = vec!["collection", "truncate", "--collection-name", "Users"];
            if let Some(raw) = filter {
                args.extend(["--filter", raw]);
            }
            let matches = CollectionArgs::augment_args(clap::Command::new("collection"))
                .try_get_matches_from(args)
                .unwrap();
            let result = CollectionArgs::from_arg_matches(&matches)
                .unwrap()
                .execute(&ctx)
                .await;
            if matches!(filter, Some("" | "  " | "bad" | "null")) {
                assert!(
                    result
                        .unwrap_err()
                        .to_string()
                        .starts_with("failed to parse filter:"),
                    "{filter:?}"
                );
            } else {
                result.unwrap();
                let (method, uri, body) = requests.pop().unwrap();
                assert_eq!(method, Method::DELETE);
                assert_eq!(uri, "/api/v0/collections/Users/truncate");
                match filter {
                    None => assert!(body.is_empty()),
                    Some(raw) => assert_eq!(
                        serde_json::from_slice::<Value>(&body).unwrap(),
                        json!({"filter": serde_json::from_str::<Value>(raw).unwrap()})
                    ),
                }
            }
            assert!(requests.is_empty(), "unexpected request for {filter:?}");
        }
    })
    .unwrap();
}
