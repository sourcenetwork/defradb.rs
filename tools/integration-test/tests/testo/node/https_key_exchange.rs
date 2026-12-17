use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use futures::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use integration_test::test_case::State;
use net::tls::{provider, TlsAcceptor, TlsConnector};
use nuclei::net::TcpStream;
use nuclei::time::{sleep, timeout};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use rustls::{ClientConfig, NamedGroup, RootCertStore, ServerConfig, SupportedProtocolVersion};
use serde::Serialize;
use testo::prelude::*;

#[derive(Clone, Debug, Serialize)]
struct HttpsKeyExchange;

impl Action for HttpsKeyExchange {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_https_key_exchange(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.http.hybrid_key_exchange")]
#[mantra_macros::req_test("defra.http.outbound_hybrid_key_exchange")]
fn https_negotiates_hybrid_and_accepts_classical_clients() {
    testo::action::execute::<State, HttpsKeyExchange, HttpsKeyExchange>(
        State::default(),
        &[ActionInstance::Sync(HttpsKeyExchange)],
    );
}

async fn check_https_key_exchange(edge: edge::Edge) {
    let root = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let cert_path = root.path().join("cert.pem");
    let key_path = root.path().join("key.pem");
    std::fs::write(&cert_path, cert.cert.pem()).unwrap();
    std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();

    let mut config = cli::config::Config {
        rootdir: root.path().to_path_buf(),
        ..Default::default()
    };
    config.datastore.store = cli::config::DatastoreType::Memory;
    config.net.p2p_disabled = true;
    config.keyring.disabled = true;
    config.api.pubkey_path = cert_path.display().to_string();
    config.api.privkey_path = key_path.display().to_string();

    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let node = cli::commands::Node::new(config, None, edge.clone())
        .await
        .unwrap()
        .with_http_listener(listener);
    let shutdown = node.shutdown_tx.clone();
    let task = edge.spawn(node.run());

    let health_url = format!("https://{address}/health-check");
    let client = net::http::Client::builder(edge.clone())
        .no_proxy()
        .add_root_certificate(net::tls::Certificate::from_der(cert.cert.der()).unwrap())
        .timeout(Duration::from_secs(2))
        .build()
        .unwrap();
    timeout(Duration::from_secs(10), async {
        loop {
            if let Ok(response) = client.get(&health_url).send().await {
                assert_eq!(response.status(), net::http::StatusCode::OK);
                assert_eq!(response.json::<String>().await.unwrap(), "Healthy");
                break;
            }
            sleep(Duration::from_millis(20)).await;
        }

        assert_native_client_exchange(&client, &cert).await;
        assert_reqwest_client_exchange(edge.clone(), &cert).await;

        let cert = cert.cert.der();
        assert_exchange(
            address,
            cert,
            &rustls::version::TLS13,
            NamedGroup::X25519MLKEM768,
        )
        .await;
        assert_exchange(address, cert, &rustls::version::TLS13, NamedGroup::X25519).await;
        assert_exchange(
            address,
            cert,
            &rustls::version::TLS12,
            NamedGroup::secp256r1,
        )
        .await;
    })
    .await
    .expect("HTTPS health checks timed out");

    shutdown.send(()).await.unwrap();
    timeout(Duration::from_secs(5), task)
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.http.outbound_hybrid_key_exchange")]
fn pinc_wss_client_config_prefers_hybrid_key_exchange() {
    let edge = edge::testing::edge();
    edge.block_on(async {
        let root = tempfile::tempdir().unwrap();
        let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let ca_path = root.path().join("ca.pem");
        std::fs::write(&ca_path, cert.cert.pem()).unwrap();

        let config = net::tls::client_config_with(Some(&ca_path)).await.unwrap();
        let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.get_ref().local_addr().unwrap();
        let server_config = tls13_server_config(&cert);

        let serve = async move {
            let (socket, _) = listener.accept().await.unwrap();
            let stream = TlsAcceptor::from(Arc::new(server_config))
                .accept(socket)
                .await
                .unwrap();
            stream
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .unwrap()
                .name()
        };
        let dial = async move {
            let socket = TcpStream::connect(address).await.unwrap();
            let stream = TlsConnector::from(config)
                .connect(ServerName::from(address.ip()), socket)
                .await
                .unwrap();
            stream
                .get_ref()
                .1
                .negotiated_key_exchange_group()
                .unwrap()
                .name()
        };

        let (server_group, client_group) = futures::join!(serve, dial);
        assert_eq!(server_group, NamedGroup::X25519MLKEM768);
        assert_eq!(client_group, NamedGroup::X25519MLKEM768);
    })
    .unwrap();
}

async fn assert_exchange(
    address: SocketAddr,
    cert: &CertificateDer<'static>,
    version: &'static SupportedProtocolVersion,
    expected: NamedGroup,
) {
    let mut provider = provider();
    if expected != NamedGroup::X25519MLKEM768 {
        Arc::make_mut(&mut provider)
            .kx_groups
            .retain(|group| group.name() == expected);
    }
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    let config = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[version])
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth();
    let socket = TcpStream::connect(address).await.unwrap();
    let server_name = ServerName::from(address.ip());
    let mut stream = TlsConnector::from(Arc::new(config))
        .connect(server_name, socket)
        .await
        .unwrap();
    let group = stream.get_ref().1.negotiated_key_exchange_group().unwrap();
    assert_eq!(group.name(), expected);

    let request =
        format!("GET /health-check HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    stream.write_all(request.as_bytes()).await.unwrap();
    stream.flush().await.unwrap();
    let mut status = String::new();
    BufReader::new(stream).read_line(&mut status).await.unwrap();
    assert_eq!(status, "HTTP/1.1 200 OK\r\n");
}

async fn assert_native_client_exchange(
    client: &net::http::Client,
    cert: &rcgen::CertifiedKey<rcgen::KeyPair>,
) {
    let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.get_ref().local_addr().unwrap();
    let config = tls13_server_config(cert);

    let serve = async {
        let (socket, _) = listener.accept().await.unwrap();
        let stream = TlsAcceptor::from(Arc::new(config))
            .accept(socket)
            .await
            .unwrap();
        let group = stream.get_ref().1.negotiated_key_exchange_group().unwrap();
        assert_eq!(group.name(), NamedGroup::X25519MLKEM768);

        let mut stream = BufReader::new(stream);
        loop {
            let mut line = String::new();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        stream.get_mut().flush().await.unwrap();
    };
    let url = format!("https://{address}/health-check");
    let ((), response) = futures::join!(serve, client.get(&url).send());
    assert_eq!(response.unwrap().status(), net::http::StatusCode::OK);
}

async fn assert_reqwest_client_exchange(
    edge: edge::Edge,
    cert: &rcgen::CertifiedKey<rcgen::KeyPair>,
) {
    let listener = nuclei::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.get_ref().local_addr().unwrap();
    let config = tls13_server_config(cert);

    let serve = edge.spawn(async move {
        let (socket, _) = listener.accept().await.unwrap();
        let stream = TlsAcceptor::from(Arc::new(config))
            .accept(socket)
            .await
            .unwrap();
        let group = stream.get_ref().1.negotiated_key_exchange_group().unwrap();
        assert_eq!(group.name(), NamedGroup::X25519MLKEM768);

        let mut stream = BufReader::new(stream);
        loop {
            let mut line = String::new();
            assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
            if line == "\r\n" {
                break;
            }
        }
        stream
            .get_mut()
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        stream.get_mut().flush().await.unwrap();
    });

    let der = cert.cert.der().clone();
    let url = format!("https://{address}/health-check");
    let response = edge::compat(async move {
        let client = reqwest::Client::builder()
            .add_root_certificate(reqwest::Certificate::from_der(der.as_ref()).unwrap())
            .build()
            .unwrap();
        client.get(url).send().await.unwrap()
    });
    assert_eq!(response.await.status(), reqwest::StatusCode::OK);
    serve.await.unwrap();
}

fn tls13_server_config(cert: &rcgen::CertifiedKey<rcgen::KeyPair>) -> ServerConfig {
    let key = PrivateKeyDer::Pkcs8(cert.signing_key.serialize_der().into());
    ServerConfig::builder_with_provider(provider())
        .with_protocol_versions(&[&rustls::version::TLS13])
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(vec![cert.cert.der().clone()], key)
        .unwrap()
}
