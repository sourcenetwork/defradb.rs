use super::{certify, eventually, free_address, height, now, pair, provider, run_until, Following};
use super::{ACCOUNT_KEY, CHAIN_ID};
use std::sync::Arc;
use std::time::Duration;

use vera::vera_rs::{
    DeviceEncryptionKey, GenesisSource, SealedBulletinCommand as Command, SealedBulletinError,
};
use vera::VeraProvider as _;
use vera_node::{DeviceKey, EmbeddedNode, SoloDeployment, SoloGenesis};

#[nuclei::test]
async fn bulletin_fences_follow_the_branch_that_survived_takeover() {
    let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let roots = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let edge = edge::testing::edge();
    let keys = [
        DeviceKey::generate().unwrap(),
        DeviceKey::generate().unwrap(),
    ];
    let device = keys[1].public_key().as_ref().try_into().unwrap();
    let seed: [u8; 32] = keys[1].encode().as_slice().try_into().unwrap();
    let reader_device = ed25519_dalek::SigningKey::from_bytes(&seed);
    let identity = SoloGenesis {
        sealed_bulletin: true,
        chain_id: CHAIN_ID,
        operators: serde_json::from_value(serde_json::json!({
            "threshold": 1,
            "keys": [ACCOUNT_KEY],
        }))
        .unwrap(),
        timestamp: now(),
        policies: Vec::new(),
        devices: keys.iter().map(DeviceKey::public_key).collect(),
    };
    let deployment = SoloDeployment::create(&identity, free_address()).unwrap();
    let [laptop_device, phone_device] = pair(
        [directories[0].path(), directories[1].path()],
        &deployment,
        keys,
    );
    let laptop = EmbeddedNode::start(laptop_device.active.clone())
        .await
        .unwrap();
    let phone = EmbeddedNode::start(phone_device.backup.clone())
        .await
        .unwrap();
    let trust = hex::encode(commonware_codec::Encode::encode(laptop.consensus_key()));
    let genesis = GenesisSource::Hosted(laptop.genesis_id().0);
    let laptop_provider = provider(
        Arc::new(Following::new(&laptop, &edge)),
        &trust,
        genesis,
        roots[0].path(),
        &edge,
        None,
    )
    .await;
    let publisher = laptop_provider.delegation_audience().unwrap().worker;
    let namespace = "branch-fence";
    let key = DeviceEncryptionKey::from_seed(&[7; 32]);
    let reader = laptop_provider
        .prove_sealed_bulletin_reader(namespace, &reader_device, &key)
        .await
        .unwrap();
    for command in [
        Command::RegisterNamespace(namespace),
        Command::EnableNamespace(namespace),
        Command::SetReader {
            namespace,
            device,
            reader: Some(&reader),
        },
    ] {
        let receipt = laptop_provider
            .submit_sealed_bulletin(command)
            .await
            .unwrap();
        assert!(receipt.success(), "{receipt:?}");
    }

    let plaintext = b"retained across the takeover";
    let envelope = laptop_provider
        .prepare_sealed_bulletin_post(namespace, &publisher, &[device], plaintext)
        .await
        .unwrap();
    let retained = laptop_provider
        .publish_sealed_bulletin_with_revision(&envelope)
        .await
        .unwrap();
    run_until(&phone, retained.revision).await;
    let next_holder = phone_device.key.public_key();
    eventually(Duration::from_secs(60), || laptop.hand_over(&next_holder)).await;
    phone.stop().await.unwrap();
    laptop.resume().await.unwrap();
    let withdrawal = laptop_provider
        .submit_sealed_bulletin_with_revision(Command::SetReader {
            namespace,
            device,
            reader: None,
        })
        .await
        .unwrap();
    assert!(withdrawal.receipt.success(), "{withdrawal:?}");
    assert!(matches!(
        laptop_provider
            .prepare_sealed_bulletin_after(
                namespace,
                &publisher,
                &[device],
                plaintext,
                &withdrawal.fence
            )
            .await,
        Err(SealedBulletinError::InvalidRecipients)
    ));
    laptop.stop().await.unwrap();

    let mut phone = EmbeddedNode::start(phone_device.backup.clone())
        .await
        .unwrap();
    let change = eventually(Duration::from_secs(60), || phone.takeover_change()).await;
    assert!(change.cut.height >= retained.revision);
    assert!(change.cut.height < withdrawal.revision);
    phone
        .take_over(deployment.keys().clone(), certify(change))
        .await
        .unwrap();
    assert_eq!(phone.term(), 1);
    let phone_provider = provider(
        Arc::new(Following::new(&phone, &edge)),
        &trust,
        genesis,
        roots[1].path(),
        &edge,
        None,
    )
    .await;
    let phone_worker = phone_provider.delegation_audience().unwrap().worker;
    for revision in change.cut.height..=withdrawal.revision {
        let namespace = format!("advance-{revision}");
        let receipt = phone_provider
            .submit_sealed_bulletin(Command::RegisterNamespace(&namespace))
            .await
            .unwrap();
        assert!(receipt.success(), "{receipt:?}");
    }
    assert!(height(&phone).await > withdrawal.revision);
    assert_eq!(
        phone_provider
            .open_sealed_bulletin_after(namespace, &retained.id, &device, &key, &retained.fence)
            .await
            .unwrap()
            .as_deref(),
        Some(plaintext.as_slice())
    );
    assert!(matches!(
        phone_provider
            .prepare_sealed_bulletin_after(namespace, &phone_worker, &[device], plaintext, &withdrawal.fence)
            .await,
        Err(SealedBulletinError::DiscardedFence(revision)) if revision == withdrawal.revision
    ));
    phone.stop().await.unwrap();
}
