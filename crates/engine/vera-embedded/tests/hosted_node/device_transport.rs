//! The account key enrolls a listed device's post-quantum transport key, and
//! the host checks the certified binding under the home's committees: a
//! context naming another home, a later height or another admission is
//! refused, and so is a device with no enrolled key.

use vera_embedded::{DeviceChange, DeviceKey, HostDevice, HostedNode, Switching, TransportSeed};

use super::{approved, config, now};

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_transport")]
async fn an_enrolled_device_transport_key_verifies_and_a_mismatched_context_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let creator = DeviceKey::generate().unwrap();
    let mut settings = config(directory.path());
    settings.deployment.devices.push(creator.public_key());
    settings.device = HostDevice::Active {
        record: None,
        switching: Some(Switching::new(creator, Vec::new())),
    };
    let host = HostedNode::start(settings, &edge).await.unwrap();
    host.transport_status().await.expect("transport status");
    // Even a proof of absence needs a finalized revision, not just genesis.
    let joining = DeviceKey::generate().unwrap().public_key();
    let listed = <[u8; 32]>::try_from(joining.as_ref()).unwrap();
    let admission = host
        .device_request(DeviceChange::Add(joining), now() + 300)
        .await
        .unwrap();
    host.administer(&approved(admission)).await.unwrap();
    let context = host.device_transport_context(listed).await.unwrap();
    assert_eq!(context.genesis_id, host.genesis_id());

    assert!(host
        .current_device_transport_evidence(&context)
        .await
        .unwrap()
        .is_none());
    let absent = host
        .certified_device_transport_evidence(&context, 0)
        .await
        .expect_err("no key is enrolled yet");
    assert!(
        absent.to_string().contains("no certified transport key"),
        "{absent}"
    );

    let seed = TransportSeed::generate().unwrap();
    let stale = seed
        .device_enrollment(
            &context.genesis_id,
            context.sequence + 1,
            listed,
            context.admission,
        )
        .unwrap();
    let refused = host
        .device_transport_request(&stale, now() + 300)
        .await
        .expect_err("signed for another sequence");
    assert!(refused.to_string().contains("proof rejected"), "{refused}");
    let enrollment = seed
        .device_enrollment(
            &context.genesis_id,
            context.sequence,
            listed,
            context.admission,
        )
        .unwrap();
    let request = host
        .device_transport_request(&enrollment, now() + 300)
        .await
        .unwrap();
    host.administer(&approved(request)).await.unwrap();

    let evidence = host
        .certified_device_transport_evidence(&context, 0)
        .await
        .unwrap();
    let key = host
        .verify_device_transport(&context, &evidence, 0)
        .await
        .unwrap();
    assert_eq!(key, enrollment.key);
    let (_, current) = host
        .current_device_transport_evidence(&context)
        .await
        .unwrap()
        .expect("enrolled binding");
    assert_eq!(current, enrollment.key);

    let mut other_home = context.clone();
    other_home.genesis_id = [5; 32];
    let later = evidence.height() + 1;
    for (refused, why) in [
        (
            host.verify_device_transport(&other_home, &evidence, 0)
                .await,
            "does not match the expected home",
        ),
        (
            host.verify_device_transport(&context, &evidence, later)
                .await,
            "does not match the expected height",
        ),
    ] {
        let refused = refused.expect_err(why);
        assert!(refused.to_string().contains(why), "{refused}");
    }
    let mut readmitted = context.clone();
    readmitted.admission += 1;
    let refused = host
        .verify_device_transport(&readmitted, &evidence, 0)
        .await
        .expect_err("another admission");
    assert!(refused.to_string().contains("transport proof"), "{refused}");

    host.stop().await.unwrap();
}
