use super::*;
use blockstore::{Blockstore, DefraBlockstore};
use p2p::transport::{P2PTransport, TransportEvent};

async fn check(local: bool, mode: AccessMode) {
    let db = database(local).await;
    let created = document(&db, true).await;
    let blockstore = DefraBlockstore::new(db.store().clone(), false);
    let root = Block::from_dag_cbor(created.commit_block.as_deref().unwrap()).unwrap();
    let mut blocks = Vec::new();
    for link in root.links.as_deref().unwrap_or_default() {
        blocks.push(
            Block::from_dag_cbor(&blockstore.get(&link.link).await.unwrap().unwrap()).unwrap(),
        );
    }
    blocks.push(root);
    let mut signatures = Vec::new();
    let mut encryption = Vec::new();
    for block in blocks {
        signatures.extend(block.signature);
        encryption.extend(block.encryption);
    }
    assert!(signatures.len() >= 3);
    assert!(!encryption.is_empty());
    let source = peer(db, mode, Arc::new(events::NoOpBus::new())).await;
    let config = defra_pinc::PincEndpointConfig::new(
        defra_pinc::generate_seed().unwrap(),
        "127.0.0.1:0".parse().unwrap(),
    );
    let (requester, mut responses, _, task) =
        defra_pinc::spawn_endpoint(config, edge::testing::edge())
            .await
            .unwrap();
    let provider = source.transport.local_peer_id().clone();
    requester
        .dial(
            &provider,
            source.transport.listen_addresses().await.unwrap(),
        )
        .await
        .unwrap();
    for cid in signatures.into_iter().chain(encryption) {
        let query = requester
            .sync_blocks(cid, vec![provider.clone()], vec![cid])
            .await
            .unwrap();
        let car = p2p::rt::time::timeout(DEADLINE, async {
            loop {
                match responses.recv().await.unwrap() {
                    TransportEvent::CarFetchResponse {
                        query_id: Some(id),
                        root_cid,
                        car_data,
                        ..
                    } if id == query && root_cid == cid => break car_data,
                    TransportEvent::BlockSyncComplete {
                        query_id,
                        success: false,
                        error,
                        ..
                    } if query_id == query => panic!("CAR request failed: {error:?}"),
                    _ => {}
                }
            }
        })
        .await
        .unwrap();
        let (_, served) = p2p::sync::car::decode_car(&car).unwrap();
        if local {
            assert!(served.is_empty(), "local auxiliary block {cid} was served");
        } else {
            assert!(
                served.iter().any(|(found, _)| found == &cid),
                "shared auxiliary block {cid} was omitted"
            );
        }
    }
    requester.shutdown().await.unwrap();
    task.await.unwrap();
    source.shutdown.shutdown().await;
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn local_auxiliary_blocks_are_not_served_in_open_mode() {
    run(async { check(true, AccessMode::Open).await });
}

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn shared_auxiliary_blocks_remain_readable_in_controlled_mode() {
    run(async { check(false, AccessMode::Controlled).await });
}
