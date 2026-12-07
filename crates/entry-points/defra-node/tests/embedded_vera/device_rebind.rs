//! A device on a port the system picked, started again in place after a
//! failed switch: it binds the port its first node bound, so the devices
//! that dial it still reach it.

use std::time::Duration;

use defra_node::vera_embedded::{Device, DeviceKey, Error, HostConfig, HostedNode, Switching};
use defra_node::EmbeddedVeraDevice;

use super::devices::{laptop, phone};
use super::switching::{certify, free_address, identity, until_settled, vera};

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn a_restart_after_a_failed_switch_binds_the_port_the_first_node_bound() {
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
        let deployment = identity().deal(free_address()).expect("deployment");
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

        // Keys of another deployment fail the take-over once the phone's
        // node stopped for it, and completing the switch asks for them
        // again: the slot stays empty.
        let hosted = vera(&phone);
        let certificate = certify(until_settled(|| hosted.takeover_change()).await);
        let other = identity().deal(free_address()).expect("other deployment");
        let failed = hosted
            .take_over(other.keys().clone(), certificate.clone())
            .await
            .expect_err("a start with another deployment's keys fails");
        assert!(
            matches!(&failed, Error::Host(error) if !error.node_runs()),
            "{failed}"
        );
        let again = hosted
            .complete_switch()
            .await
            .expect_err("the same keys fail again");
        assert!(
            matches!(&again, Error::Host(error) if !error.node_runs()),
            "{again}"
        );

        hosted
            .restart(EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment.clone()),
                switching: Some(Switching::new(keys[1].clone(), vec![laptop_device])),
            })
            .await
            .expect("the phone starts as the active device");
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
