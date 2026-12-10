use super::*;
use blockstore::{Blockstore, DefraBlockstore};
use events::Bus;
use p2p::message::PushLogBroadcast;
use p2p::transport::{PeerId, TransportEvent};

#[test]
#[mantra_macros::req_test("defra.net.local_only")]
fn an_unlinked_local_car_member_does_not_stop_shared_recovery() {
    run(async {
        let source = database(false).await;
        let created = document(&source, false).await;
        let root = created.commit_cid.unwrap();
        let root_bytes = created.commit_block.unwrap();
        let source_store = DefraBlockstore::new(source.store().clone(), false);
        let mut blocks = vec![(root, root_bytes.to_vec())];
        let mut cursor = 0;
        while cursor < blocks.len() {
            let (_, bytes) = &blocks[cursor];
            if let Ok(block) = Block::from_dag_cbor(bytes) {
                for cid in block
                    .links
                    .into_iter()
                    .flatten()
                    .map(|link| link.link)
                    .chain(block.signature)
                {
                    blocks.push((cid, source_store.get(&cid).await.unwrap().unwrap().to_vec()));
                }
            }
            cursor += 1;
        }
        let local = Block::new(
            defra_core::CrdtDelta::CollectionDefinition(Box::new(
                defra_core::CollectionDefinitionDeltaPayload::new(1)
                    .with_name("Unrelated")
                    .with_local(true),
            )),
            vec![],
            vec![],
        );
        let local_cid = local.generate_cid().unwrap();
        blocks.push((local_cid, local.to_dag_cbor().unwrap()));
        let target_db = database(false).await;
        let collection_id = target_db
            .get_collection("User")
            .unwrap()
            .unwrap()
            .collection_id()
            .to_owned();
        let bus = Arc::new(events::ChannelBus::new());
        let mut merged = bus.subscribe(&[events::EventName::MergeComplete]);
        let target = peer(target_db.clone(), AccessMode::Open, bus).await;
        let broadcast = PushLogBroadcast::new(
            created.doc_id.to_string(),
            root.to_bytes().into(),
            collection_id,
            String::new(),
            root_bytes,
        );
        target
            .coordinator
            .manager()
            .process_pushlog(&broadcast, None, false, None)
            .await
            .unwrap();
        let refs: Vec<_> = blocks
            .iter()
            .map(|(cid, bytes)| (cid, bytes.as_slice()))
            .collect();
        let car = car_fixture(root, &refs);
        target
            .coordinator
            .handle_transport_event(TransportEvent::CarFetchResponse {
                query_id: None,
                peer_id: PeerId::new("fixture".into()),
                root_cid: root,
                car_data: car,
            })
            .await
            .unwrap();
        p2p::rt::time::timeout(DEADLINE, merged.recv())
            .await
            .unwrap()
            .unwrap();
        let collection = target_db.get_collection("User").unwrap().unwrap();
        let txn = target_db.new_txn(true).await.unwrap();
        let stored = collection
            .get_by_doc_id(
                &txn.datastore().unwrap(),
                &txn.systemstore().unwrap(),
                &created.doc_id,
            )
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            stored.get("name").unwrap(),
            &document::NormalValue::String("private".into())
        );
        assert!(!target
            .coordinator
            .manager()
            .blockstore()
            .has(&local_cid)
            .await
            .unwrap());
        drop(txn);
        target.shutdown.shutdown().await;
    });
}

fn car_fixture(root: cid::Cid, blocks: &[(&cid::Cid, &[u8])]) -> Vec<u8> {
    use ciborium::value::Value;
    let mut link = vec![0];
    link.extend(root.to_bytes());
    let header = Value::Map(vec![
        (
            Value::Text("roots".into()),
            Value::Array(vec![Value::Tag(42, Box::new(Value::Bytes(link)))]),
        ),
        (Value::Text("version".into()), Value::Integer(1.into())),
    ]);
    let mut header_bytes = Vec::new();
    ciborium::into_writer(&header, &mut header_bytes).unwrap();
    let mut out = Vec::new();
    length(&mut out, header_bytes.len());
    out.extend(header_bytes);
    for (cid, bytes) in blocks {
        let cid = cid.to_bytes();
        length(&mut out, cid.len() + bytes.len());
        out.extend(cid);
        out.extend_from_slice(bytes);
    }
    let (roots, decoded) = p2p::sync::car::decode_car(&out).unwrap();
    assert_eq!(roots, vec![root]);
    assert_eq!(decoded.len(), blocks.len());
    out
}

fn length(out: &mut Vec<u8>, mut value: usize) {
    while value >= 128 {
        out.push((value as u8 & 0x7f) | 0x80);
        value >>= 7;
    }
    out.push(value as u8);
}
