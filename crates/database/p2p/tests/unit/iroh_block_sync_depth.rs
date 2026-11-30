use super::super::endpoint_config::AllowlistState;
use super::*;
use crate::sync::car::encode_car_response;
use multihash_codetable::{Code, MultihashDigest};

/// Answer one CAR request with `root`, returning the request once the client closes.
async fn serve_capturing(endpoint: Endpoint, root: cid::Cid) -> CarFetchRequest {
    let connection = endpoint.accept().await.unwrap().await.unwrap();
    let (mut send, mut recv) = connection.accept_bi().await.unwrap();
    assert_eq!(
        protocols::read_stream_tag(&mut recv).await.unwrap(),
        protocols::STREAM_CAR
    );
    let framed = recv.read_to_end(4096).await.unwrap();
    let request: CarFetchRequest = protocols::decode(&framed[4..]).unwrap();
    let response = encode_car_response(&[root], &[(&root, b"block")], &[]).unwrap();
    send.write_all(&response).await.unwrap();
    send.finish().unwrap();
    let _ = connection.closed().await;
    request
}

/// The receiver's depth cut and haves reach the provider on the wire, and a
/// sync without them still asks for the whole closure.
#[nuclei::test]
async fn block_sync_sends_the_receivers_depth_cut() {
    edge::compat(async {
        nuclei::time::timeout(std::time::Duration::from_secs(10), async {
            let held = cid::Cid::new_v1(0x71, Code::Sha2_256.digest(b"held"));
            for (max_depth, haves) in [(Some(3), vec![held]), (None, Vec::new())] {
                let client = tests::localhost_endpoint(vec![]).await;
                let provider_endpoint =
                    tests::localhost_endpoint(vec![protocols::ALPN_MUX.to_vec()]).await;
                let root = cid::Cid::new_v1(0x71, Code::Sha2_256.digest(b"block"));
                let serve_task = nuclei::spawn(edge::compat(serve_capturing(
                    provider_endpoint.clone(),
                    root,
                )));
                let cache = new_connection_cache(GossipHandle::new());
                let admission = Arc::new(PeerAdmission::new(AllowlistState::AcceptAll));
                let peer_map = Arc::new(SharedPeerMap::new());
                let provider = PeerId::new(provider_endpoint.id().to_string());
                let addr = provider_endpoint.addr().ip_addrs().next().copied().unwrap();
                let connection =
                    connect_with_cache(&client, &provider, Some(addr), &cache, &admission)
                        .await
                        .unwrap();
                peer_map.increment_connections(provider_endpoint.id(), Some(addr), connection);
                let (tx, mut rx) = crate::sync::dispatch_queue(8);

                handle_block_sync(
                    BlockSyncResources::new(
                        edge::testing::edge(),
                        client.clone(),
                        peer_map,
                        cache,
                        tx,
                        admission,
                        Default::default(),
                    ),
                    QueryId(90),
                    CarFetchRequest::block_sync(
                        root,
                        vec![root],
                        max_depth,
                        haves.clone(),
                        Vec::new(),
                    ),
                    vec![provider],
                )
                .await;

                assert!(matches!(
                    rx.recv().await,
                    Some(TransportEvent::CarFetchResponse { .. })
                ));
                client.close().await;
                let expected = CarFetchRequest {
                    accept_chunked: true,
                    max_depth,
                    ..CarFetchRequest::selective_dag(root, vec![root])
                }
                .with_haves(haves);
                assert_eq!(serve_task.join().await.unwrap(), expected);
                provider_endpoint.close().await;
            }
        })
        .await
        .expect("CAR provider should answer promptly");
    })
    .await
}
