use std::net::{SocketAddr, TcpListener};
use std::sync::Arc;
use std::time::Duration;

use futures::io::{AsyncReadExt, AsyncWriteExt};
use integration_test::test_case::State;
use net::tls::{provider, TlsConnector};
use nuclei::net::TcpStream;
use nuclei::time::{sleep, timeout};
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, NamedGroup, RootCertStore};
use serde::Serialize;
use testo::prelude::*;

const LIMIT: Duration = Duration::from_secs(10);

#[derive(Clone, Copy, Debug, Serialize)]
struct PgWireTls;

impl Action for PgWireTls {
    type TState = State;

    fn execute(&self, state: &mut State) {
        let edge = edge::testing::edge();
        state
            .block_on(edge.spawn(check_pg_wire_tls(edge.clone())))
            .unwrap();
    }
}

#[test]
#[mantra_macros::req_test("defra.pg_compat.tls")]
fn pg_wire_tls_negotiates_hybrid_and_requires_tls() {
    testo::action::execute::<State, PgWireTls, PgWireTls>(
        State::default(),
        &[ActionInstance::Sync(PgWireTls)],
    );
}

async fn check_pg_wire_tls(edge: edge::Edge) {
    let root = tempfile::tempdir().unwrap();
    let cert = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
    let certs = root.path().join("certs");
    std::fs::create_dir(&certs).unwrap();
    let cert_path = certs.join("server.crt");
    let key_path = certs.join("server.key");
    std::fs::write(&cert_path, cert.cert.pem()).unwrap();
    std::fs::write(&key_path, cert.signing_key.serialize_pem()).unwrap();

    let (address, shutdown, task) =
        start_node(&edge, root.path(), Some((&cert_path, &key_path)), false).await;
    assert_hybrid_tls(&address, cert.cert.der()).await;
    assert_direct_hybrid_tls(&address, cert.cert.der()).await;
    assert_plaintext_ready(&address).await;
    stop_node(shutdown, task).await;

    // The node finds the same pair under its rootdir, which satisfies the
    // requirement without configured paths.
    let (address, shutdown, task) = start_node(&edge, root.path(), None, true).await;
    assert_hybrid_tls(&address, cert.cert.der()).await;
    assert_plaintext_refused(&address).await;
    stop_node(shutdown, task).await;
}

async fn start_node(
    edge: &edge::Edge,
    root: &std::path::Path,
    certificate: Option<(&std::path::Path, &std::path::Path)>,
    require_tls: bool,
) -> (
    SocketAddr,
    nuclei::sync::mpsc::Sender<()>,
    edge::Task<cli::Result<()>>,
) {
    let mut config = cli::config::Config {
        rootdir: root.to_path_buf(),
        ..Default::default()
    };
    config.datastore.store = cli::config::DatastoreType::Memory;
    config.net.p2p_disabled = true;
    config.keyring.disabled = true;
    integration_test::unpin_workers(&mut config);
    if let Some((cert, key)) = certificate {
        config.api.pubkey_path = cert.display().to_string();
        config.api.privkey_path = key.display().to_string();
    }
    config.api.pg_require_tls = require_tls;
    let http_listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let pg_reservation = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = pg_reservation.local_addr().unwrap();
    config.api.pg_address = address.to_string();
    let node = cli::commands::Node::new(config, None, edge.clone())
        .await
        .unwrap()
        .with_http_listener(http_listener);
    let shutdown = node.shutdown_tx.clone();
    drop(pg_reservation);
    let task = edge.spawn(node.run());
    (address, shutdown, task)
}

async fn stop_node(shutdown: nuclei::sync::mpsc::Sender<()>, task: edge::Task<cli::Result<()>>) {
    shutdown.send(()).await.unwrap();
    timeout(LIMIT, task).await.unwrap().unwrap().unwrap();
}

async fn connect(address: SocketAddr) -> TcpStream {
    timeout(LIMIT, async {
        loop {
            match TcpStream::connect(address).await {
                Ok(stream) => break stream,
                Err(_) => sleep(Duration::from_millis(20)).await,
            }
        }
    })
    .await
    .expect("PG endpoint did not start")
}

async fn assert_hybrid_tls(
    address: &SocketAddr,
    cert: &rustls::pki_types::CertificateDer<'static>,
) {
    let mut client = connect(*address).await;
    client
        .write_all(&[0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f])
        .await
        .unwrap();
    client.flush().await.unwrap();
    let mut accepted = [0u8; 1];
    client.read_exact(&mut accepted).await.unwrap();
    assert_eq!(accepted, [b'S']);

    let mut stream = TlsConnector::from(Arc::new(client_config(cert)))
        .connect(ServerName::from(address.ip()), client)
        .await
        .unwrap();
    let group = stream.get_ref().1.negotiated_key_exchange_group().unwrap();
    assert_eq!(group.name(), NamedGroup::X25519MLKEM768);

    stream.write_all(&startup()).await.unwrap();
    stream.flush().await.unwrap();
    let (kinds, _) = messages_until_ready(&mut stream).await;
    assert_eq!(kinds.last(), Some(&b'Z'));
}

async fn assert_direct_hybrid_tls(
    address: &SocketAddr,
    cert: &rustls::pki_types::CertificateDer<'static>,
) {
    let client = connect(*address).await;
    let mut stream = TlsConnector::from(Arc::new(client_config(cert)))
        .connect(ServerName::from(address.ip()), client)
        .await
        .unwrap();
    let group = stream.get_ref().1.negotiated_key_exchange_group().unwrap();
    assert_eq!(group.name(), NamedGroup::X25519MLKEM768);

    stream.write_all(&startup()).await.unwrap();
    stream.flush().await.unwrap();
    let (kinds, _) = messages_until_ready(&mut stream).await;
    assert_eq!(kinds.last(), Some(&b'Z'));
}

fn client_config(cert: &rustls::pki_types::CertificateDer<'static>) -> ClientConfig {
    let mut roots = RootCertStore::empty();
    roots.add(cert.clone()).unwrap();
    ClientConfig::builder_with_provider(provider())
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_root_certificates(roots)
        .with_no_client_auth()
}

async fn assert_plaintext_ready(address: &SocketAddr) {
    let mut client = connect(*address).await;
    client.write_all(&startup()).await.unwrap();
    client.flush().await.unwrap();
    let (kinds, _) = messages_until_ready(&mut client).await;
    assert_eq!(kinds.last(), Some(&b'Z'));
}

async fn assert_plaintext_refused(address: &SocketAddr) {
    let mut client = connect(*address).await;
    client.write_all(&startup()).await.unwrap();
    client.flush().await.unwrap();
    let (kind, body) = next_message(&mut client).await;
    assert_eq!(kind, b'E');
    assert_eq!(error_field(&body, b'C'), Some(b"28000".as_slice()));
    assert_eq!(
        error_field(&body, b'M'),
        Some(b"TLS is required on this Postgres endpoint".as_slice())
    );
    let mut rest = Vec::new();
    client.read_to_end(&mut rest).await.unwrap();
    assert!(
        rest.is_empty(),
        "the refused connection closed with {rest:?}"
    );
}

fn error_field(body: &[u8], wanted: u8) -> Option<&[u8]> {
    let mut rest = body;
    while let Some((&field, value)) = rest.split_first() {
        if field == 0 {
            break;
        }
        let end = value.iter().position(|&byte| byte == 0)?;
        if field == wanted {
            return Some(&value[..end]);
        }
        rest = &value[end + 1..];
    }
    None
}

fn startup() -> Vec<u8> {
    let mut body = 196_608u32.to_be_bytes().to_vec();
    body.extend_from_slice(b"user\0anonymous\0database\0test\0\0");
    let mut bytes = (body.len() as u32 + 4).to_be_bytes().to_vec();
    bytes.extend_from_slice(&body);
    bytes
}

async fn next_message<S>(stream: &mut S) -> (u8, Vec<u8>)
where
    S: futures::io::AsyncRead + Unpin,
{
    let mut header = [0u8; 5];
    stream.read_exact(&mut header).await.unwrap();
    let length = u32::from_be_bytes(header[1..].try_into().unwrap()) as usize;
    let mut body = vec![0u8; length - 4];
    stream.read_exact(&mut body).await.unwrap();
    (header[0], body)
}

async fn messages_until_ready<S>(stream: &mut S) -> (Vec<u8>, Vec<u8>)
where
    S: futures::io::AsyncRead + Unpin,
{
    let mut kinds = Vec::new();
    let mut first = Vec::new();
    loop {
        let (kind, body) = next_message(stream).await;
        if kinds.is_empty() {
            first = body;
        }
        kinds.push(kind);
        if kind == b'Z' {
            return (kinds, first);
        }
    }
}
