use std::sync::Arc;
use std::time::{Duration, Instant};

use alloy_primitives::B256;
use alloy_sol_types::SolCall as _;
use commonware_codec::DecodeExt as _;
use serde_json::json;
use vera::vera_rs::{
    GenesisSource, NativeWorker, RpcTransport as _, SealedBulletinError, VeraRsProvider,
};
use vera::AcpTuning;
use vera_client::bulletin::sealed::{
    encode_enable_namespace, encode_publish, encode_set_reader, DeviceEncryptionKey,
    SealedPostError,
};
use vera_client::{BlsSigner, BULLETIN_ADDRESS};
use vera_domain::{
    ConsensusPublicKey, ExecutionReceipt, ReceiptResponse, RefusalKind, RefusingModule,
    RECEIPT_RESPONSE_BYTES,
};
use vera_embedded::{DeviceChange, DeviceKey, EmbeddedTransport, HostedNode};
use vera_modules::bulletin::{abi::IBulletin, keys};

use super::{approved, config, now, DEPLOYMENT};

async fn submit(
    transport: &EmbeddedTransport,
    trusted: &ConsensusPublicKey,
    owner: &BlsSigner,
    calldata: Vec<u8>,
) -> ExecutionReceipt {
    let wire = owner
        .sign_native_tx(BULLETIN_ADDRESS, calldata.into())
        .expect("sign bulletin transaction");
    let submission = transport
        .call(
            "vera_sendNativeTx",
            json!([format!("0x{}", hex::encode(wire))]),
            4096,
        )
        .await
        .expect("submit bulletin transaction");
    let submission: B256 = serde_json::from_value(submission).expect("submission identifier");
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let answer = transport
            .call(
                "vera_getReceiptProof",
                json!([submission]),
                RECEIPT_RESPONSE_BYTES,
            )
            .await
            .expect("fetch bulletin receipt proof");
        if let Some(proof) = serde_json::from_value::<Option<ReceiptResponse>>(answer)
            .expect("decode bulletin receipt proof")
        {
            return proof
                .verify(submission, trusted)
                .expect("verify bulletin receipt proof")
                .clone();
        }
        assert!(Instant::now() < deadline, "no receipt for {submission:#x}");
        nuclei::time::sleep(Duration::from_millis(50)).await;
    }
}

#[nuclei::test]
async fn sealed_bulletin_uses_certified_reader_grants_and_posts() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let transport_key = DeviceKey::generate()
        .expect("device transport key")
        .public_key();
    let device: [u8; 32] = transport_key
        .as_ref()
        .try_into()
        .expect("device public key");
    let key = DeviceEncryptionKey::from_seed(&[4; 32]);
    let mut config = config(&directory.path().join("vera"));
    config.deployment.sealed_bulletin = true;
    config.deployment.devices = vec![transport_key.clone()];
    let node = HostedNode::start(config, &edge).await.expect("hosted node");
    let tuning = AcpTuning::default();
    let transport = Arc::new(node.transport(tuning.request_timeout));
    let trusted = ConsensusPublicKey::decode(hex::decode(node.consensus_key()).unwrap())
        .expect("consensus key");
    let owner = BlsSigner::new(7u64.into(), DEPLOYMENT).expect("namespace owner");
    let namespace = "hosted-readers";
    let send = |calldata| submit(&transport, &trusted, &owner, calldata);
    for calldata in [
        IBulletin::registerNamespaceCall {
            namespace: namespace.into(),
        }
        .abi_encode(),
        encode_enable_namespace(namespace),
        encode_set_reader(namespace, device, Some(&key.public_key())),
    ] {
        let receipt = send(calldata).await;
        assert!(receipt.success(), "{receipt:?}");
    }

    let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
        .expect("keyring");
    let worker =
        NativeWorker::open(&directory.path().join("worker"), &keyring, DEPLOYMENT).expect("worker");
    let provider = VeraRsProvider::with_transport(
        transport.clone(),
        transport.clone(),
        node.consensus_key(),
        GenesisSource::Hosted(node.genesis_id()),
        &[42; 32],
        worker,
        &tuning,
        None,
        &edge,
    )
    .await
    .expect("provider");
    let provider = vera::VeraDocumentACP::new(Arc::new(provider));
    let plaintext = b"encrypted hosted bulletin";
    let devices = [device];
    let post = provider
        .prepare_sealed_bulletin_post(namespace, owner.did(), &devices, plaintext)
        .await
        .expect("seal using the certified grant");
    let id = keys::generate_post_id(&keys::namespace_id(namespace), &post.encode().unwrap());
    let receipt = send(encode_publish(&post).unwrap()).await;
    assert!(receipt.success(), "{receipt:?}");
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &id, &device, &key)
            .await
            .expect("open the certified post")
            .as_deref(),
        Some(plaintext.as_slice())
    );
    let wrong_key = DeviceEncryptionKey::from_seed(&[5; 32]);
    assert!(matches!(
        provider
            .open_sealed_bulletin_post(namespace, &id, &device, &wrong_key)
            .await,
        Err(SealedBulletinError::Crypto(SealedPostError::RecipientKeys))
    ));

    let queued = provider
        .prepare_sealed_bulletin_post(
            namespace,
            owner.did(),
            &devices,
            b"queued before revocation",
        )
        .await
        .expect("seal while still granted");
    let receipt = send(encode_set_reader(namespace, device, None)).await;
    assert!(receipt.success(), "{receipt:?}");
    assert!(matches!(
        provider
            .prepare_sealed_bulletin_post(namespace, owner.did(), &devices, plaintext)
            .await,
        Err(SealedBulletinError::InvalidRecipients)
    ));

    let receipt = send(encode_publish(&queued).unwrap()).await;
    assert!(!receipt.success(), "{receipt:?}");
    let refusal = receipt.refusal.expect("certified bulletin refusal");
    assert_eq!(refusal.module, RefusingModule::Bulletin);
    assert_eq!(refusal.kind, RefusalKind::Unauthorized);
    let queued_id =
        keys::generate_post_id(&keys::namespace_id(namespace), &queued.encode().unwrap());
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &queued_id, &device, &key)
            .await
            .expect("verify the rejected post is absent"),
        None
    );
    let receipt = send(encode_set_reader(
        namespace,
        device,
        Some(&key.public_key()),
    ))
    .await;
    assert!(receipt.success(), "{receipt:?}");
    let removal = node
        .device_request(DeviceChange::Remove(transport_key), now() + 300)
        .await
        .expect("prepare removal of the enrolled device");
    node.administer(&approved(removal))
        .await
        .expect("remove the device while its namespace grant remains recorded");
    assert!(matches!(
        provider
            .prepare_sealed_bulletin_post(namespace, owner.did(), &devices, plaintext)
            .await,
        Err(SealedBulletinError::InvalidRecipients)
    ));

    node.stop().await.expect("stop hosted node");
}
