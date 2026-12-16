//! A device on a port the system picked, started again in place by a
//! switch: it binds the port its first node bound, so the devices that dial
//! it still reach it.

use std::time::Duration;

use defra_node::vera_embedded::{Device, DeviceKey, Error, HostConfig, HostedNode};
use defra_node::EmbeddedVeraDevice;

use super::devices::{laptop, phone};
use super::switching::{certify, free_address, identity, until_settled, vera};

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn a_switch_binds_the_port_the_first_node_bound() {
    workers::block_on(async {
        let directories = [
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
            tempfile::tempdir().unwrap(),
        ];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        let deployment = super::home::deal(&[
            (&keys[0], directories[0].path()),
            (&keys[1], directories[1].path()),
        ]);
        let laptop = laptop(directories[0].path(), &deployment, &keys[0]).await;
        let laptop_device = Device {
            key: keys[0].public_key(),
            address: laptop.embedded_vera_consensus_addr().expect("listener"),
        };
        // The laptop admits the phone by its key and never dials it, so the
        // address it lists before the phone bound one is a placeholder.
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: free_address(),
            }])
            .await
            .expect("the phone is admitted");
        let phone = phone(
            directories[1].path(),
            &deployment,
            &keys[1],
            "127.0.0.1:0".parse().expect("address"),
            laptop_device.clone(),
        )
        .await;
        let address = phone
            .embedded_vera_consensus_addr()
            .expect("a consensus listener");
        assert_ne!(address.port(), 0, "the port the system chose");
        laptop.shutdown().await.expect("laptop shutdown");
        drop(laptop);

        // The phone takes the deployment over: its node stops and starts in
        // place as the validator, on the port the first one bound.
        let hosted = vera(&phone);
        let certificate = certify(until_settled(|| hosted.takeover_change()).await);
        hosted
            .take_over(certificate)
            .await
            .expect("the phone takes the deployment over");
        assert!(hosted.is_active().await);
        assert_eq!(phone.embedded_vera_consensus_addr(), Some(address));

        let taken = HostedNode::start(
            HostConfig {
                transport: Default::default(),
                data_dir: directories[2].path().join("vera"),
                deployment: identity(),
                device: EmbeddedVeraDevice::Alone,
                listen: address,
                dialable: None,
                start_deadline: Duration::from_secs(60),
                stop_deadline: Duration::from_secs(30),
            },
            &edge::testing::edge(),
        )
        .await
        .expect_err("the restarted phone holds the address");
        assert!(
            matches!(&taken, Error::Host(error) if error.is_p2p_bind()),
            "{taken}"
        );

        phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}
