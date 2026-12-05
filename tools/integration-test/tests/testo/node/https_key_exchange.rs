use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use futures::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use net::tls::{provider, TlsConnector};
use nuclei::net::TcpStream;
use nuclei::time::{sleep, timeout};
use rustls::pki_types::{CertificateDer, ServerName};
use rustls::{ClientConfig, NamedGroup, RootCertStore, SupportedProtocolVersion};

#[nuclei::test]
#[mantra_macros::req_test("defra.http.hybrid_key_exchange")]
async fn https_negotiates_hybrid_and_accepts_classical_clients() {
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
    let edge = edge::testing::edge();
    let node = cli::commands::Node::new(config, None, edge.clone())
        .await
        .unwrap()
        .with_http_listener(listener);
    let shutdown = node.shutdown_tx.clone();
    let task = nuclei::spawn(node.run());

    let health_url = format!("https://{address}/health-check");
    let client = net::http::Client::builder(edge)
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
    timeout(Duration::from_secs(5), task.join())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
}

async fn assert_exchange(
    address: SocketAddr,
    cert: &CertificateDer<'static>,
    version: &'static SupportedProtocolVersion,
    expected: NamedGroup,
) {
    let mut provider = provider();
    assert_eq!(provider.kx_groups[0].name(), NamedGroup::X25519MLKEM768);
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
