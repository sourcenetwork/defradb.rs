//! How a call to a peer that cannot be called ends, and how a peer is named.

use std::future::Future;

use bytes::Bytes;
use db::stream::signing::SignedGraph;
use defra_pinc::{PincAllowlistConfig, PincEndpointConfig, PincTransport};
use futures::stream;
use p2p::transport::PeerId;
use p2p::P2PTransport;
use query::executor::QueryRequest;
use query::txn::WriteOutcome;

use super::*;
use crate::rpc::{BackupExportRequest, CallError, RpcClient, RpcExport};

const WRITE: &str = "mutation { add_Users(input: []) { _docID } }";
const READ: &str = "query { Users { name } }";

/// The ID of a node that is not there.
fn stranger() -> PeerId {
    defra_pinc::peer_id_from_seeds(&defra_pinc::PeerSeeds::generate().unwrap()).unwrap()
}

/// An endpoint on loopback that allows `allowed` when it is given, and serves
/// no API.
async fn endpoint(allowed: Option<Vec<String>>) -> PincTransport {
    let config = PincEndpointConfig {
        allowlist: allowed.map_or(PincAllowlistConfig::AcceptAll, |ids| {
            PincAllowlistConfig::Explicit(ids.into_iter().collect())
        }),
        ..PincEndpointConfig::new(
            defra_pinc::PeerSeeds::generate().unwrap(),
            (std::net::Ipv4Addr::LOCALHOST, 0).into(),
        )
    };
    defra_pinc::spawn_endpoint(config, edge::testing::edge())
        .await
        .unwrap()
        .0
}

/// Makes a client of the peer a test is about, once for each way of using it.
trait Clients<Client>: Fn() -> Client {}

impl<Make, Client> Clients<Client> for Make where Make: Fn() -> Client {}

/// What each way of using a peer says when the peer cannot be used. Each
/// uses a client of its own: a node that refused this one at the handshake
/// shows a second call on the same connection only as a stream cut after it
/// opened.
async fn each_surface<F>(client: impl Clients<F>) -> Vec<(&'static str, CallError)>
where
    F: Future<Output = RpcClient>,
{
    let pieces = || stream::iter([Ok::<_, String>(vec![1u8; 10])]);
    vec![
        (
            "a write",
            client()
                .await
                .execute(QueryRequest::new(WRITE), None)
                .await
                .unwrap_err(),
        ),
        (
            "a read",
            client()
                .await
                .execute(QueryRequest::new(READ), None)
                .await
                .unwrap_err(),
        ),
        (
            "a subscription",
            client()
                .await
                .subscribe(QueryRequest::new(READ))
                .await
                .err()
                .expect("no subscription"),
        ),
        (
            "an import",
            client()
                .await
                .import_backup(None, pieces())
                .await
                .unwrap_err(),
        ),
        (
            "a signing session",
            client()
                .await
                .client_sign(QueryRequest::new(WRITE), None, &mut Nothing)
                .await
                .unwrap_err(),
        ),
        (
            "an export",
            export_failure(
                client()
                    .await
                    .export_backup(BackupExportRequest::default())
                    .await,
            )
            .await,
        ),
        (
            "an incremental export",
            export_failure(client().await.export_backup_chain(pieces()).await).await,
        ),
    ]
}

/// A write is `aborted`; anything that cannot write has no outcome.
fn outcome_of(surface: &str) -> Option<WriteOutcome> {
    matches!(surface, "a write" | "an import" | "a signing session")
        .then_some(WriteOutcome::Aborted)
}

/// A graph with nothing to sign, which is all a session needs to start.
struct Nothing;

impl SignedGraph for Nothing {
    fn public_key_hex(&self) -> &str {
        "00"
    }

    fn doc_ids(&self) -> impl Iterator<Item = &str> {
        std::iter::empty()
    }

    fn is_complete(&self) -> bool {
        false
    }

    fn respond(&mut self, _: &[Bytes]) -> db::Result<Vec<Vec<u8>>> {
        Ok(Vec::new())
    }

    fn response_key(&self, _: &QueryRequest) -> Option<String> {
        Some("add_User".to_owned())
    }
}

/// How an export ends: it opens without waiting for the peer, so a peer that
/// cannot serve it says so when the first piece is read.
async fn export_failure(export: Result<RpcExport, CallError>) -> CallError {
    let mut export = match export {
        Ok(export) => export,
        Err(error) => return error,
    };
    match export.next().await {
        Some(Err(error)) => error,
        other => panic!("the export did not fail: {other:?}"),
    }
}

async fn caller_of(peer: &PincTransport, caller: PincTransport) -> RpcClient {
    let addrs = peer.listen_addresses().await.unwrap();
    RpcClient::new(caller, peer.local_peer_id().clone(), addrs, None)
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_nobody_can_dial_is_unreachable_and_a_write_to_it_is_aborted() {
    edge::testing::edge()
        .block_on(async {
            let nobody = stranger();
            let client =
                || async { RpcClient::new(endpoint(None).await, nobody.clone(), Vec::new(), None) };
            for (surface, error) in each_surface(client).await {
                assert!(
                    matches!(&error, CallError::Unreachable { outcome, .. }
                        if *outcome == outcome_of(surface)),
                    "{surface}: {error:?}"
                );
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_whose_allowlist_refuses_this_node_is_unreachable_and_a_write_is_aborted() {
    edge::testing::edge()
        .block_on(async {
            let target = endpoint(Some(vec![stranger().to_string()])).await;
            let client = || async { caller_of(&target, endpoint(None).await).await };
            for (surface, error) in each_surface(client).await {
                assert!(
                    matches!(&error, CallError::Unreachable { outcome, .. }
                        if *outcome == outcome_of(surface)),
                    "{surface}: {error:?}"
                );
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.lost_answer")]
fn a_peer_that_serves_no_api_says_so_and_a_write_to_it_is_aborted() {
    edge::testing::edge()
        .block_on(async {
            let target = endpoint(None).await;
            let client = || async { caller_of(&target, endpoint(None).await).await };
            for (surface, error) in each_surface(client).await {
                assert!(
                    matches!(&error, CallError::NotServed { outcome, .. }
                        if *outcome == outcome_of(surface)),
                    "{surface}: {error:?}"
                );
            }
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.net.p2p_rpc.embedded")]
fn a_peer_is_named_by_its_id_in_any_capitals_and_never_by_this_nodes_own() {
    edge::testing::edge()
        .block_on(async {
            let me = endpoint(None).await;
            let dialer = PeerDialer::new(me.clone());
            let other = endpoint(None).await;
            let id = other.local_peer_id().to_string();
            let shouted = id.to_uppercase();
            assert_ne!(id, shouted);
            let named = dialer.client(&shouted, None).unwrap();
            assert_eq!(named.peer.to_string(), id, "the canonical ID");
            let addrs = other.listen_addresses().await.unwrap();
            let address = format!("{shouted}@{}", addrs[0]);
            assert_eq!(dialer.client(&address, None).unwrap().peer.to_string(), id);
            let schemed = format!("PINC://{address}");
            assert_eq!(dialer.client(&schemed, None).unwrap().peer.to_string(), id);

            let own = me.local_peer_id().to_string();
            let own_addrs = me.listen_addresses().await.unwrap();
            let own_with_address = format!("{}@{}", own.to_uppercase(), own_addrs[0]);
            for text in [own.clone(), own.to_uppercase(), own_with_address] {
                let refused = dialer.client(&text, None).err().expect("refused");
                assert!(
                    matches!(&refused, PeerNameError::Own(id) if *id == own),
                    "{refused}"
                );
            }
            for text in ["", "not a peer", "12345"] {
                let refused = dialer.client(text, None).err().expect("refused");
                assert!(
                    matches!(&refused, PeerNameError::Invalid(_)),
                    "{text}: {refused}"
                );
                assert!(refused.to_string().contains("invalid peer ID"), "{refused}");
            }
        })
        .unwrap();
}
