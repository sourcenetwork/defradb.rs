use std::sync::{
    atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
    Arc,
};

use alloy_primitives::B256;
use defra_core::thread_bounds::MaybeBoxFuture;
use regolith::sync::OnceCell;
use serde_json::Value;
use vera::vera_rs::{
    NativeWorker, RpcTransport, SealedBulletinCommand, SealedBulletinError, VeraRsProvider,
};
use vera::AcpTuning;
use vera_client::bulletin::sealed::{DeviceEncryptionKey, ReaderPossession, SealedPostError};
use vera_domain::{NativeRequest, RefusalKind, RefusingModule};
use vera_embedded::{DeviceChange, DeviceKey, EmbeddedTransport, HostedNode};
use vera_modules::bulletin::keys;

use super::{approved, config, now, DEPLOYMENT};

#[derive(Default)]
struct LostReply {
    armed: AtomicBool,
    submissions: AtomicUsize,
    accepted: OnceCell<B256>,
    holder_height: AtomicU64,
    ancestry_unavailable: AtomicBool,
}

struct LoseSubmissionReply {
    transport: Arc<EmbeddedTransport>,
    fault: Arc<LostReply>,
}

impl RpcTransport for LoseSubmissionReply {
    fn call<'a>(
        &'a self,
        method: &'a str,
        params: Value,
        max_bytes: usize,
    ) -> MaybeBoxFuture<'a, vera::Result<Value>> {
        Box::pin(async move {
            if method == "vera_sendNativeTx" {
                self.fault.submissions.fetch_add(1, Ordering::Relaxed);
            }
            if method == "vera_getAncestryProof"
                && self.fault.ancestry_unavailable.load(Ordering::Relaxed)
            {
                return Err(vera::ProviderError::Unavailable(
                    "test ancestry unavailable".into(),
                ));
            }
            let mut response = self.transport.call(method, params, max_bytes).await?;
            if method == "vera_nodeStatus" {
                let holder_height = self.fault.holder_height.load(Ordering::Relaxed);
                if holder_height != 0 {
                    response["finalizedHeight"] = holder_height.into();
                }
            }
            if method == "vera_sendNativeTx" && self.fault.armed.swap(false, Ordering::Relaxed) {
                let accepted = serde_json::from_value(response).expect("submission identifier");
                self.fault
                    .accepted
                    .set(accepted)
                    .expect("record one accepted submission");
                return Err(vera::ProviderError::Unavailable(
                    "submission reply lost".into(),
                ));
            }
            Ok(response)
        })
    }
}

/// The device's proof that it accepts `key` as its reader key.
async fn reader_proof(
    provider: &vera::VeraDocumentACP,
    namespace: &str,
    device: &DeviceKey,
    key: &DeviceEncryptionKey,
) -> ReaderPossession {
    let seed: [u8; 32] = device.encode().as_slice().try_into().expect("device seed");
    provider
        .prove_sealed_bulletin_reader(
            namespace,
            &ed25519_dalek::SigningKey::from_bytes(&seed),
            key,
        )
        .await
        .expect("reader proof")
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_sealed_bulletin")]
async fn sealed_bulletin_uses_certified_reader_grants_and_posts() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let device_key = DeviceKey::generate().expect("device transport key");
    let transport_key = device_key.public_key();
    let device: [u8; 32] = transport_key
        .as_ref()
        .try_into()
        .expect("device public key");
    let key = DeviceEncryptionKey::from_seed(&[4; 32]);
    let mut config = config(&directory.path().join("vera"));
    config.deployment.sealed_bulletin = true;
    config.deployment.devices = vec![transport_key.clone()];
    let node = HostedNode::start(config.clone(), &edge)
        .await
        .expect("hosted node");
    let tuning = AcpTuning::default();
    let namespace = "hosted-readers";
    let keyring = Arc::new(
        keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
            .expect("keyring"),
    );
    let worker_dir = directory.path().join("worker");
    let lost_reply = Arc::new(LostReply::default());
    let open_provider = async |node: &HostedNode| {
        let transport = Arc::new(node.transport(tuning.request_timeout));
        let worker = NativeWorker::open_with_keyring(&worker_dir, keyring.clone(), DEPLOYMENT)
            .expect("worker");
        let publisher = worker.did().to_owned();
        let provider = VeraRsProvider::with_transition(
            Arc::new(LoseSubmissionReply {
                transport: transport.clone(),
                fault: lost_reply.clone(),
            }),
            transport.clone(),
            node.home_trust().expect("home trust"),
            Arc::new(vera::vera_rs::Secp256k1Signer::from_slice(&[42; 32]).expect("actor key")),
            worker,
            &tuning,
            None,
            &edge,
        )
        .await
        .expect("provider");
        (vera::VeraDocumentACP::new(Arc::new(provider)), publisher)
    };
    let (provider, publisher) = open_provider(&node).await;
    assert!(!provider.hybrid_worker_enrolled().await.unwrap());
    let change = provider.stage_hybrid_worker().await.unwrap();
    assert!(!provider.hybrid_worker_enrolled().await.unwrap());
    let enrollment = node
        .hybrid_enrollment_request(change, now() + 300)
        .await
        .unwrap();
    node.administer(&approved(enrollment)).await.unwrap();
    assert!(provider.hybrid_worker_enrolled().await.unwrap());
    drop(provider);
    let (provider, reopened_publisher) = open_provider(&node).await;
    assert_eq!(reopened_publisher, publisher);
    assert!(provider.hybrid_worker_enrolled().await.unwrap());
    let reader = reader_proof(&provider, namespace, &device_key, &key).await;
    for command in [
        SealedBulletinCommand::RegisterNamespace(namespace),
        SealedBulletinCommand::EnableNamespace(namespace),
    ] {
        let receipt = provider
            .submit_sealed_bulletin(command)
            .await
            .expect("configure bulletin");
        assert!(receipt.success(), "{receipt:?}");
    }
    let grant = provider
        .submit_sealed_bulletin_with_revision(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: Some(&reader),
        })
        .await
        .expect("certified grant fence");
    assert!(grant.receipt.success(), "{grant:?}");
    let plaintext = b"encrypted hosted bulletin";
    let devices = [device];
    lost_reply.holder_height.store(u64::MAX, Ordering::Relaxed);
    assert!(matches!(
        provider
            .prepare_sealed_bulletin_post(namespace, &publisher, &devices, plaintext)
            .await,
        Err(SealedBulletinError::Provider(_))
    ));
    lost_reply.holder_height.store(0, Ordering::Relaxed);
    let post = provider
        .prepare_sealed_bulletin_after(namespace, &publisher, &devices, plaintext, &grant.fence)
        .await
        .expect("seal using the exact certified grant");
    let id = keys::generate_post_id(&keys::namespace_id(namespace), &post.encode().unwrap());
    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: Some(&reader),
        })
        .await
        .expect("repeat the active grant after sealing");
    assert!(receipt.success(), "{receipt:?}");
    let mut wrong_context = post.clone();
    wrong_context.header.genesis_id[0] ^= 1;
    assert!(matches!(
        provider
            .submit_sealed_bulletin(SealedBulletinCommand::Publish(&wrong_context))
            .await,
        Err(SealedBulletinError::PublicationContext)
    ));
    lost_reply.armed.store(true, Ordering::Relaxed);
    assert!(matches!(
        provider.submit_sealed_bulletin(SealedBulletinCommand::Publish(&post)).await,
        Err(SealedBulletinError::Provider(vera::ProviderError::Unavailable(message)))
            if message.contains("submission reply lost")
    ));
    let accepted = *lost_reply.accepted.get().expect("accepted submission");
    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::Publish(&post))
        .await
        .expect("recover original publication");
    assert_eq!(receipt.tx_hash, accepted);
    assert!(receipt.success(), "{receipt:?}");
    let publication =
        std::fs::read(worker_dir.join("confirmed/00000000000000000004.entry")).unwrap();
    let publication: Value = serde_json::from_slice(&publication).unwrap();
    assert_eq!(
        publication["submission"],
        serde_json::to_value(accepted).unwrap()
    );
    let wire = hex::decode(publication["wire"].as_str().unwrap()).unwrap();
    assert!(
        matches!(NativeRequest::decode_wire(&wire).unwrap(), NativeRequest::Hybrid(tx) if tx.generation() == 1)
    );
    let submissions = lost_reply.submissions.load(Ordering::Relaxed);
    drop(provider);
    let (provider, reopened_publisher) = open_provider(&node).await;
    assert_eq!(reopened_publisher, publisher);
    let envelope = vera::vera_rs::SealedPost::decode(&post.encode().unwrap()).unwrap();
    let confirmed = provider
        .publish_sealed_bulletin_with_revision(&envelope)
        .await
        .expect("recover the publication identity and exact fence");
    assert_eq!(confirmed.id, id);
    assert_eq!(lost_reply.submissions.load(Ordering::Relaxed), submissions);

    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &id, &device, &key)
            .await
            .expect("open the certified post")
            .as_deref(),
        Some(plaintext.as_slice())
    );
    let stale_body = b"queued before rotation";
    let stale = provider
        .prepare_sealed_bulletin_post(namespace, &publisher, &devices, stale_body)
        .await
        .expect("seal for the original key");
    let replacement_key = DeviceEncryptionKey::from_seed(&[5; 32]);
    let replacement = reader_proof(&provider, namespace, &device_key, &replacement_key).await;
    let unproven = ReaderPossession {
        public_key: replacement.public_key,
        proof: reader.proof,
    };
    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: Some(&unproven),
        })
        .await
        .expect("certified refusal of a key the device did not accept");
    assert!(!receipt.success(), "{receipt:?}");
    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: Some(&replacement),
        })
        .await
        .expect("certify reader key rotation");
    assert!(receipt.success(), "{receipt:?}");

    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::Publish(&stale))
        .await
        .expect("certify refusal of the retired key binding");
    let refusal = receipt.refusal.expect("certified bulletin refusal");
    assert_eq!(refusal.module, RefusingModule::Bulletin);
    assert_eq!(refusal.kind, RefusalKind::Unauthorized);
    let stale_id = keys::generate_post_id(&keys::namespace_id(namespace), &stale.encode().unwrap());
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &stale_id, &device, &key)
            .await
            .expect("verify the stale publication is absent"),
        None
    );

    let fresh = provider
        .prepare_sealed_bulletin_post(namespace, &publisher, &devices, stale_body)
        .await
        .expect("reseal the body for the replacement key");
    assert_eq!(
        fresh.header.recipients[0].key_epoch,
        stale.header.recipients[0].key_epoch + 1
    );
    let fresh_id = provider
        .publish_sealed_bulletin_post(&fresh)
        .await
        .expect("publish using the new binding");
    drop(provider);
    let genesis = node.genesis_id();
    node.stop()
        .await
        .expect("stop after rotating the reader key");
    let node = HostedNode::start(config, &edge)
        .await
        .expect("reopen the same hosted deployment");
    assert_eq!(node.genesis_id(), genesis);
    let (provider, reopened_publisher) = open_provider(&node).await;
    assert_eq!(reopened_publisher, publisher);
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &fresh_id, &device, &replacement_key)
            .await
            .expect("open the new post after reopening")
            .as_deref(),
        Some(stale_body.as_slice())
    );
    assert!(matches!(
        provider
            .open_sealed_bulletin_post(namespace, &fresh_id, &device, &key)
            .await,
        Err(SealedBulletinError::Crypto(SealedPostError::RecipientKeys))
    ));
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &id, &device, &key)
            .await
            .expect("open the historical post with its original key")
            .as_deref(),
        Some(plaintext.as_slice())
    );
    assert!(matches!(
        provider
            .open_sealed_bulletin_post(namespace, &id, &device, &replacement_key)
            .await,
        Err(SealedBulletinError::Crypto(SealedPostError::RecipientKeys))
    ));

    let queued = provider
        .prepare_sealed_bulletin_post(namespace, &publisher, &devices, b"queued before revocation")
        .await
        .expect("seal while still granted");
    let withdrawal = provider
        .submit_sealed_bulletin_with_revision(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: None,
        })
        .await
        .expect("certify withdrawal");
    assert!(withdrawal.receipt.success(), "{withdrawal:?}");
    assert!(withdrawal.revision > confirmed.revision);
    assert_eq!(
        provider
            .open_sealed_bulletin_after(namespace, &id, &device, &key, &confirmed.fence)
            .await
            .expect("the certified post remains on the active branch")
            .as_deref(),
        Some(plaintext.as_slice())
    );
    let mut replaced = confirmed.fence.clone();
    replaced.block_hash[0] ^= 1;
    assert!(matches!(
        provider.open_sealed_bulletin_after(namespace, &id, &device, &key, &replaced).await,
        Err(SealedBulletinError::DiscardedFence(height)) if height == replaced.revision
    ));
    assert!(matches!(
        provider.prepare_sealed_bulletin_after(namespace, &publisher, &devices, plaintext, &replaced).await,
        Err(SealedBulletinError::DiscardedFence(height)) if height == replaced.revision
    ));
    lost_reply
        .ancestry_unavailable
        .store(true, Ordering::Relaxed);
    assert!(matches!(
        provider.open_sealed_bulletin_after(namespace, &id, &device, &key, &confirmed.fence).await,
        Err(SealedBulletinError::FenceEvidence { revision, .. }) if revision == confirmed.revision
    ));
    lost_reply
        .ancestry_unavailable
        .store(false, Ordering::Relaxed);
    assert!(matches!(
        provider
            .prepare_sealed_bulletin_at_least(
                namespace,
                &publisher,
                &devices,
                plaintext,
                withdrawal.revision,
            )
            .await,
        Err(SealedBulletinError::InvalidRecipients)
    ));

    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::Publish(&queued))
        .await
        .expect("certify stale publication refusal");
    assert!(!receipt.success(), "{receipt:?}");
    let refusal = receipt.refusal.expect("certified bulletin refusal");
    assert_eq!(refusal.module, RefusingModule::Bulletin);
    assert_eq!(refusal.kind, RefusalKind::Unauthorized);
    assert_eq!(
        provider
            .publish_sealed_bulletin_post(&envelope)
            .await
            .unwrap(),
        id
    );

    let queued_id =
        keys::generate_post_id(&keys::namespace_id(namespace), &queued.encode().unwrap());
    assert_eq!(
        provider
            .open_sealed_bulletin_post(namespace, &queued_id, &device, &replacement_key)
            .await
            .expect("verify the rejected post is absent"),
        None
    );
    let receipt = provider
        .submit_sealed_bulletin(SealedBulletinCommand::SetReader {
            namespace,
            device,
            reader: Some(&replacement),
        })
        .await
        .expect("certify reader re-enrollment");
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
            .prepare_sealed_bulletin_post(namespace, &publisher, &devices, plaintext)
            .await,
        Err(SealedBulletinError::InvalidRecipients)
    ));

    node.stop().await.expect("stop hosted node");
}
