//! The HTTP client against a server on nuclei sockets.

mod support;

use std::error::Error as StdError;
use std::io;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::StreamExt;
use http_body_util::Full;
use net::http::header::AUTHORIZATION;
use net::http::tls::{Certificate, TlsError, Version as TlsVersion};
use net::http::{
    Client, Error as HttpError, HeaderMap, HeaderValue, RequestBuilder, Resolve, ResolveFuture,
    StatusCode, Version,
};
use regolith::sync::SegQueue;
use serde_json::{json, Value};

fn url(address: std::net::SocketAddr, path: &str) -> String {
    format!("http://{address}{path}")
}

fn plain() -> Client {
    Client::builder(edge::testing::edge())
        .no_proxy()
        .build()
        .expect("a client")
}

#[test]
fn a_json_body_goes_and_comes_back() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let sent = json!({"name": "Inkheart", "pages": 534});

            let response = plain()
                .post(url(address, "/echo"))
                .json(&sent)
                .send()
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.headers()["x-method"], "POST");
            assert_eq!(response.json::<Value>().await.unwrap(), sent);
        })
        .unwrap();
}

#[test]
fn a_query_is_appended_to_the_one_in_the_url() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;

            let text = plain()
                .get(url(address, "/query?a=1"))
                .query(&[("b", "two words")])
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();

            assert_eq!(text, "a=1&b=two+words");
        })
        .unwrap();
}

#[test]
fn an_error_status_is_reported_with_the_status() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;

            let response = plain()
                .get(url(address, "/status/404"))
                .send()
                .await
                .unwrap();
            let error = response.error_for_status().unwrap_err();

            assert!(error.is_status());
            assert_eq!(error.status(), Some(StatusCode::NOT_FOUND));
        })
        .unwrap();
}

#[test]
fn a_request_past_its_time_limit_fails_as_a_timeout() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;

            let error = plain()
                .get(url(address, "/slow"))
                .timeout(Duration::from_millis(100))
                .send()
                .await
                .unwrap_err();

            assert!(error.is_timeout());
            assert!(!error.is_connect());
        })
        .unwrap();
}

#[test]
fn a_closed_port_is_a_connect_error() {
    edge::testing::edge()
        .block_on(async {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            drop(listener);

            let error = plain().get(url(address, "/")).send().await.unwrap_err();

            assert!(error.is_connect());
        })
        .unwrap();
}

#[test]
fn redirects_are_followed_and_change_the_method_as_the_status_says() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let client = plain();
            let method_after = |code: u16| {
                let client = client.clone();
                async move {
                    client
                        .post(url(address, &format!("/redirect/{code}")))
                        .body("payload")
                        .send()
                        .await
                        .unwrap()
                        .text()
                        .await
                        .unwrap()
                }
            };

            assert_eq!(method_after(302).await, "GET");
            assert_eq!(method_after(303).await, "GET");
            assert_eq!(method_after(307).await, "POST");
            assert_eq!(method_after(308).await, "POST");
        })
        .unwrap();
}

#[test]
fn an_authenticated_endpoint_can_disable_redirects() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .no_redirect()
                .build()
                .unwrap();
            let response = client
                .post(url(address, "/redirect/307"))
                .body("payload")
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        })
        .unwrap();
}

#[test]
fn credentials_follow_a_redirect_only_to_the_same_origin() {
    edge::testing::edge()
        .block_on(async {
            let (first, second) = (support::start(None).await, support::start(None).await);
            let mut defaults = HeaderMap::new();
            defaults.insert(AUTHORIZATION, HeaderValue::from_static("Bearer default"));
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .default_headers(defaults)
                .build()
                .unwrap();
            let redirect_to = |target| {
                let location = url(target, "/authorization");
                client.get(url(first, &format!("/redirect/302?to={location}")))
            };
            let seen = |request: RequestBuilder| async move {
                request.send().await.unwrap().text().await.unwrap()
            };

            assert_eq!(seen(redirect_to(first)).await, "Bearer default");
            assert_eq!(seen(redirect_to(second)).await, "");
            assert_eq!(seen(redirect_to(second).bearer_auth("own")).await, "");
        })
        .unwrap();
}

#[test]
fn a_body_streams_in_pieces() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;

            let mut stream = plain()
                .post(url(address, "/echo"))
                .body(vec![7u8; 64 * 1024])
                .send()
                .await
                .unwrap()
                .bytes_stream();
            let mut received = 0;
            while let Some(piece) = stream.next().await {
                received += piece.unwrap().len();
            }

            assert_eq!(received, 64 * 1024);
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.declared_length")]
fn declared_length_is_stable_across_reads_and_head() {
    edge::testing::edge()
        .block_on(async {
            let edge = edge::testing::edge();
            let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.get_ref().local_addr().unwrap();
            let service =
                tower::service_fn(|request: http::Request<hyper::body::Incoming>| async move {
                    let response = http::Response::builder();
                    let abc = Bytes::from_static(b"abc");
                    match request.uri().path() {
                        "/fixed" => response.header("content-length", "3").body(Full::new(abc)),
                        "/zero" => response
                            .header("content-length", "0")
                            .body(Full::new(Bytes::new())),
                        "/chunked" => response
                            .header("transfer-encoding", "chunked")
                            .body(Full::new(abc)),
                        _ => unreachable!(),
                    }
                });
            let _server = edge.spawn(net::server::serve(listener, None, service, edge.clone()));

            let client = plain();
            for (request, length, body) in [
                (client.get(url(address, "/fixed")), Some(3), "abc"),
                (client.head(url(address, "/fixed")), Some(3), ""),
                (client.get(url(address, "/zero")), Some(0), ""),
                (client.get(url(address, "/chunked")), None, "abc"),
            ] {
                let mut response = request.send().await.unwrap();
                assert_eq!(response.content_length(), length);
                let mut remaining = body.as_bytes();
                while let Some(chunk) = response.chunk().await.unwrap() {
                    remaining = remaining
                        .strip_prefix(&chunk[..])
                        .expect("expected body bytes");
                    assert_eq!(response.content_length(), length);
                }
                assert!(remaining.is_empty());
                assert_eq!(response.content_length(), length);
            }
        })
        .unwrap();
}

/// A streamed body arrives whole, whether its length is declared or it is
/// sent chunked; it cannot be copied to send again, and a redirect that
/// would resend it is handed back rather than followed.
#[test]
fn a_streamed_request_body_is_sent_once() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let pieces = || {
                futures::stream::iter([
                    Ok::<_, io::Error>(Bytes::from_static(b"first ")),
                    Ok(Bytes::from_static(b"second")),
                ])
            };

            let chunked = plain().post(url(address, "/echo")).body_stream(pieces());
            assert!(chunked.try_clone().is_none());
            let echoed = chunked.send().await.unwrap().text().await.unwrap();
            assert_eq!(echoed, "first second");

            let declared = plain()
                .post(url(address, "/echo"))
                .header("content-length", "12")
                .body_stream(pieces())
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            assert_eq!(declared, "first second");

            let redirected = plain()
                .post(url(address, "/redirect/307?to=/echo"))
                .body_stream(pieces())
                .send()
                .await
                .unwrap();
            assert_eq!(redirected.status(), StatusCode::TEMPORARY_REDIRECT);
        })
        .unwrap();
}

#[test]
fn https_negotiates_http2_and_trusts_an_added_root() {
    edge::testing::edge()
        .block_on(async {
            let (config, root) = support::localhost_tls(&[b"h2", b"http/1.1"]);
            let address = support::start(Some(config)).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .tls_built_in_root_certs(false)
                .add_root_certificate(root)
                .build()
                .unwrap();

            let response = client
                .get(format!("https://localhost:{}/method", address.port()))
                .send()
                .await
                .unwrap();

            assert_eq!(response.version(), Version::HTTP_2);
            assert_eq!(response.text().await.unwrap(), "GET");
        })
        .unwrap();
}

#[test]
fn http1_only_stays_on_http_1_1_and_tls_versions_can_be_pinned() {
    edge::testing::edge()
        .block_on(async {
            let (config, root) = support::localhost_tls(&[b"h2", b"http/1.1"]);
            let address = support::start(Some(config)).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .tls_built_in_root_certs(false)
                .add_root_certificate(root)
                .http1_only()
                .min_tls_version(TlsVersion::Tls12)
                .max_tls_version(TlsVersion::Tls12)
                .build()
                .unwrap();

            let response = client
                .get(format!("https://localhost:{}/method", address.port()))
                .send()
                .await
                .unwrap();

            assert_eq!(response.version(), Version::HTTP_11);
        })
        .unwrap();
}

#[test]
fn an_untrusted_certificate_is_refused() {
    edge::testing::edge()
        .block_on(async {
            let (config, _root) = support::localhost_tls(&[b"http/1.1"]);
            let address = support::start(Some(config)).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .tls_built_in_root_certs(false)
                .build()
                .unwrap();

            let error = client
                .get(format!("https://localhost:{}/method", address.port()))
                .send()
                .await
                .unwrap_err();

            assert!(error.is_connect());
        })
        .unwrap();
}

#[test]
fn a_tls_version_range_with_no_version_is_refused() {
    let built = Client::builder(edge::testing::edge())
        .min_tls_version(TlsVersion::Tls13)
        .max_tls_version(TlsVersion::Tls12)
        .build();

    assert!(built.is_err_and(|error| error.is_builder()));
}

#[test]
fn no_redirect_returns_the_redirect_response_directly() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .no_redirect()
                .build()
                .unwrap();

            let response = client
                .post(url(address, "/redirect/302"))
                .body("payload")
                .send()
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::FOUND);
        })
        .unwrap();
}

#[test]
fn max_redirects_allows_up_to_the_limit_and_reports_the_failing_hop_url() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .max_redirects(1)
                .build()
                .unwrap();

            let ok = client
                .get(url(address, "/redirect/302?to=/method"))
                .send()
                .await
                .unwrap();
            assert_eq!(ok.status(), StatusCode::OK);
            assert_eq!(ok.text().await.unwrap(), "GET");

            let hop_b = url(address, "/redirect/302?to=/method");
            let error = client
                .get(url(address, &format!("/redirect/302?to={hop_b}")))
                .send()
                .await
                .unwrap_err();
            match error {
                net::Error::Http(HttpError::TooManyRedirects {
                    url: reported,
                    limit,
                }) => {
                    assert_eq!(limit, 1);
                    assert_eq!(reported, hop_b);
                }
                other => panic!("expected TooManyRedirects, got {other:?}"),
            }

            let zero = Client::builder(edge::testing::edge())
                .no_proxy()
                .max_redirects(0)
                .build()
                .unwrap();
            let hop_a = url(address, "/redirect/302?to=/method");
            let error = zero.get(&hop_a).send().await.unwrap_err();
            match error {
                net::Error::Http(HttpError::TooManyRedirects {
                    url: reported,
                    limit,
                }) => {
                    assert_eq!(limit, 0);
                    assert_eq!(reported, hop_a);
                }
                other => panic!("expected TooManyRedirects, got {other:?}"),
            }
        })
        .unwrap();
}

#[test]
fn pool_idle_timeout_reuses_when_disabled_and_reconnects_after_expiry() {
    edge::testing::edge()
        .block_on(async {
            let edge = edge::testing::edge();
            let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.get_ref().local_addr().unwrap();
            let accepts = Arc::new(AtomicUsize::new(0));
            let counter = Arc::clone(&accepts);
            let serve_edge = edge.clone();
            let _server = edge.spawn(async move {
                loop {
                    let Ok((stream, _)) = listener.accept().await else {
                        break;
                    };
                    counter.fetch_add(1, Ordering::SeqCst);
                    drop(serve_edge.spawn(async move {
                        let service = hyper::service::service_fn(|_req| async {
                            Ok::<_, std::convert::Infallible>(http::Response::new(Full::new(
                                Bytes::from_static(b"ok"),
                            )))
                        });
                        let _ = hyper::server::conn::http1::Builder::new()
                            .serve_connection(net::rt::Io::new(stream), service)
                            .await;
                    }));
                }
            });

            let persistent = Client::builder(edge.clone())
                .no_proxy()
                .http1_only()
                .pool_idle_timeout(Some(Duration::from_millis(50)))
                .pool_idle_timeout(None)
                .build()
                .unwrap();
            assert_eq!(
                persistent
                    .get(url(address, "/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "ok"
            );
            nuclei::time::sleep(Duration::from_millis(120)).await;
            assert_eq!(
                persistent
                    .get(url(address, "/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "ok"
            );
            assert_eq!(accepts.load(Ordering::SeqCst), 1);

            let expiring = Client::builder(edge.clone())
                .no_proxy()
                .http1_only()
                .pool_idle_timeout(Some(Duration::from_millis(50)))
                .build()
                .unwrap();
            assert_eq!(
                expiring
                    .get(url(address, "/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "ok"
            );
            let after_first = accepts.load(Ordering::SeqCst);
            nuclei::time::sleep(Duration::from_millis(120)).await;
            assert_eq!(
                expiring
                    .get(url(address, "/"))
                    .send()
                    .await
                    .unwrap()
                    .text()
                    .await
                    .unwrap(),
                "ok"
            );
            assert_eq!(accepts.load(Ordering::SeqCst), after_first + 1);
        })
        .unwrap();
}

#[test]
fn a_form_body_sets_content_type_and_encodes_fields() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;

            let response = plain()
                .post(url(address, "/echo"))
                .form(&[("grant_type", "refresh_token"), ("scope", "a b")])
                .send()
                .await
                .unwrap();

            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(
                response.headers()["x-content-type"],
                "application/x-www-form-urlencoded"
            );
            assert_eq!(
                response.text().await.unwrap(),
                "grant_type=refresh_token&scope=a+b"
            );

            // Top-level primitives cannot be serialized as a URL-encoded form;
            // verify the typed serde_urlencoded cause survives through send().
            let error = plain()
                .post(url(address, "/echo"))
                .form(&42u32)
                .send()
                .await
                .unwrap_err();
            assert!(error.is_builder());
            match &error {
                net::Error::Http(HttpError::Form(_)) => {
                    assert!(error.source().is_some());
                }
                other => panic!("expected HttpError::Form, got {other:?}"),
            }
        })
        .unwrap();
}

#[test]
fn pem_bundle_certificates_are_parsed_and_trusted() {
    edge::testing::edge()
        .block_on(async {
            let first = rcgen::generate_simple_self_signed(vec!["localhost".to_string()]).unwrap();
            let second = rcgen::generate_simple_self_signed(vec!["other".to_string()]).unwrap();
            let bundle = format!("{}\n{}", first.cert.pem(), second.cert.pem());

            let parsed = Certificate::from_pem_bundle(bundle.as_bytes()).unwrap();
            assert_eq!(parsed.len(), 2);
            assert!(Certificate::from_pem_bundle(b"").unwrap().is_empty());

            let truncated = format!("{}\n-----BEGIN CERTIFICATE-----\nAAAA", first.cert.pem());
            let error = Certificate::from_pem_bundle(truncated.as_bytes()).unwrap_err();
            assert!(
                matches!(error, net::Error::Tls(TlsError::Pem(_))),
                "expected typed TlsError::Pem, got {error:?}"
            );

            let key =
                rustls::pki_types::PrivateKeyDer::Pkcs8(first.signing_key.serialize_der().into());
            let mut config = net::tls::ServerConfig::builder_with_provider(net::tls::provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![first.cert.der().clone()], key)
                .unwrap();
            config.alpn_protocols = vec![b"http/1.1".to_vec()];
            let address = support::start(Some(Arc::new(config))).await;

            let mut builder = Client::builder(edge::testing::edge())
                .no_proxy()
                .tls_built_in_root_certs(false);
            for cert in parsed {
                builder = builder.add_root_certificate(cert);
            }
            let client = builder.build().unwrap();

            let response = client
                .get(format!("https://localhost:{}/method", address.port()))
                .send()
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::OK);
        })
        .unwrap();
}

struct RecordingResolver {
    allowed: Vec<String>,
    target: SocketAddr,
    seen: Arc<SegQueue<String>>,
}

impl Resolve for RecordingResolver {
    type Error = io::Error;

    fn resolve(&self, host: String, _port: u16) -> ResolveFuture<Self::Error> {
        let allowed = self.allowed.clone();
        let target = self.target;
        let seen = Arc::clone(&self.seen);
        Box::pin(async move {
            seen.push(host.clone());
            if allowed.iter().any(|name| name == &host) {
                Ok(vec![target])
            } else {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    format!("blocked host {host}"),
                ))
            }
        })
    }
}

fn drain_queue(queue: &SegQueue<String>) -> Vec<String> {
    let mut items = Vec::new();
    while let Some(item) = queue.pop() {
        items.push(item);
    }
    items
}

#[test]
fn a_custom_dns_resolver_controls_hostnames_without_intercepting_literal_ips() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let seen = Arc::new(SegQueue::new());
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .dns_resolver(Arc::new(RecordingResolver {
                    allowed: vec!["first.invalid".to_string(), "second.invalid".to_string()],
                    target: address,
                    seen: Arc::clone(&seen),
                }))
                .build()
                .unwrap();

            // Literal IP connects directly without invoking the resolver.
            let literal = client.get(url(address, "/method")).send().await.unwrap();
            assert_eq!(literal.status(), StatusCode::OK);
            assert!(drain_queue(&seen).is_empty());

            // Cross-host redirect invokes the resolver for both hostnames.
            let target = format!("http://second.invalid:{}/method", address.port());
            let redirected = client
                .get(format!(
                    "http://first.invalid:{}/redirect/302?to={target}",
                    address.port()
                ))
                .send()
                .await
                .unwrap();
            assert_eq!(redirected.status(), StatusCode::OK);
            assert_eq!(redirected.text().await.unwrap(), "GET");
            assert_eq!(
                drain_queue(&seen),
                vec!["first.invalid".to_string(), "second.invalid".to_string()]
            );

            // Denied hostname fails as a connect error.
            let blocked = client
                .get(format!("http://blocked.invalid:{}/method", address.port()))
                .send()
                .await
                .unwrap_err();
            assert!(blocked.is_connect());
        })
        .unwrap();
}

#[test]
fn tcp_keepalive_options_build_and_complete_requests() {
    edge::testing::edge()
        .block_on(async {
            let address = support::start(None).await;
            let client = Client::builder(edge::testing::edge())
                .no_proxy()
                .tcp_keepalive(Some(Duration::from_secs(15)))
                .tcp_keepalive_interval(Some(Duration::from_secs(5)))
                .tcp_keepalive_retries(Some(3))
                .build()
                .unwrap();
            let response = client.get(url(address, "/method")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.text().await.unwrap(), "GET");
        })
        .unwrap();
}
