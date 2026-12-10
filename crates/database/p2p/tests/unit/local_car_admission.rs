use super::*;

async fn receive_car(extra_local: bool, linked: bool, include_root: bool) {
    use defra_core::{Block, CollectionDefinitionDeltaPayload, CrdtDelta, DAGLink};

    let (coordinator, _events) = create_test_coordinator(
        AccessMode::Open,
        Arc::new(ReplicatorRegistry::new()),
        Arc::new(PeerStateTracker::new()),
    );
    let ((_, original), (field_cid, field)) = gated_document();
    let local = Block::new(
        CrdtDelta::CollectionDefinition(Box::new(
            CollectionDefinitionDeltaPayload::new(1)
                .with_name("LocalOnly")
                .with_local(true),
        )),
        vec![],
        vec![],
    );
    let local_cid = local.generate_cid().unwrap();
    let local_bytes = local.to_dag_cbor().unwrap();
    let mut root = Block::from_dag_cbor(&original).unwrap();
    if linked {
        root.links
            .get_or_insert_with(Vec::new)
            .push(DAGLink::new("local", local_cid));
    }
    let root_cid = root.generate_cid().unwrap();
    let root_bytes = root.to_dag_cbor().unwrap();
    let broadcast = PushLogBroadcast::new(
        "doc".into(),
        bytes::Bytes::from(root_cid.to_bytes()),
        "col-log".into(),
        "creator".into(),
        bytes::Bytes::from(root_bytes.clone()),
    );
    coordinator
        .manager()
        .process_pushlog(&broadcast, Some("peer-1"), false, None)
        .await
        .unwrap();
    assert!(coordinator
        .manager()
        .pending_dag_snapshot(&root_cid)
        .is_some());
    let mut blocks = vec![(&field_cid, field.as_slice())];
    if include_root {
        blocks.push((&root_cid, root_bytes.as_slice()));
    }
    if extra_local {
        blocks.push((&local_cid, local_bytes.as_slice()));
    }
    let car = crate::sync::car::encode_car(&[root_cid], &blocks).unwrap();
    coordinator
        .handle_car_fetch_response(random_peer_id(), root_cid, car)
        .await
        .unwrap();
    let store = coordinator.manager().blockstore();
    assert!(!store.has(&local_cid).await.unwrap());
    assert_eq!(store.has(&field_cid).await.unwrap(), !linked);
    assert_eq!(store.is_merged(&root_cid).await.unwrap(), linked);
    assert_eq!(
        coordinator
            .manager()
            .pending_dag_snapshot(&root_cid)
            .is_some(),
        !linked
    );
}

#[nuclei::test(threads = 0)]
async fn a_shared_car_imports_its_field() {
    receive_car(false, false, true).await;
}

#[nuclei::test(threads = 0)]
async fn an_unlinked_local_block_does_not_discharge_a_shared_root() {
    receive_car(true, false, true).await;
}

#[nuclei::test(threads = 0)]
async fn a_partial_shared_car_drops_its_unlinked_local_block() {
    receive_car(true, false, false).await;
}

#[nuclei::test(threads = 0)]
async fn a_root_linked_to_a_local_block_is_refused_before_import() {
    receive_car(true, true, true).await;
}

#[nuclei::test(threads = 0)]
async fn a_stored_root_linked_to_a_local_block_is_refused_before_import() {
    receive_car(true, true, false).await;
}
