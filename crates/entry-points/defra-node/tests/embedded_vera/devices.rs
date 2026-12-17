//! The account's devices, changed while the active device runs: a laptop
//! that starts as the deployment's only device on a port the system picks,
//! and a phone the host adds later, which catches up from the address the
//! laptop reports without the laptop restarting. A device removed from the
//! list is cut off; one the host listed while the laptop ran is still
//! listed after the laptop hands the deployment over and takes it back.

use std::path::Path;
use std::time::Duration;

use defra_node::vera_embedded::{
    Device, DeviceKey, DeviceRefusal, Error as VeraError, HostError, SoloDeployment, Switching,
};
use defra_node::{EmbeddedVeraDevice, Error, Node};
use vera::vera_rs::RpcTransport as _;

use super::switching::{
    bound, certify, device, eventually, identity, listing, until_settled, vera, NOBODY, PICKED,
};
use super::{create_user, created, reads_doc, users, POLICY};

/// How long a device the active one no longer lists is watched for a block.
const CUT_OFF: Duration = Duration::from_secs(10);

/// The finalized height of `node`'s own Vera node.
async fn height(node: &Node) -> u64 {
    let status = vera(node)
        .transport(Duration::from_secs(10))
        .call("vera_nodeStatus", serde_json::json!([]), 1 << 20)
        .await
        .expect("node status");
    status["finalizedHeight"].as_u64().unwrap_or(0)
}

fn refusal(result: defra_node::Result<()>) -> DeviceRefusal {
    match result {
        Err(Error::EmbeddedVera(VeraError::Host(HostError::Devices(refusal)))) => refusal,
        other => panic!("expected a refused device list, got {other:?}"),
    }
}

/// The laptop, active and listing no device, on a port the system picks and
/// reports.
pub(super) async fn laptop(directory: &Path, deployment: &SoloDeployment, key: &DeviceKey) -> Node {
    device(
        directory,
        42,
        EmbeddedVeraDevice::Active {
            deployment: Box::new(deployment.clone()),
            switching: Some(Switching::new(key.clone(), Vec::new())),
        },
    )
    .await
}

/// The phone, a backup of the laptop at `laptop`, on a port the system picks
/// and reports: [`bound`] says where it bound, for the laptop to list.
pub(super) async fn phone(
    directory: &Path,
    deployment: &SoloDeployment,
    key: &DeviceKey,
    laptop: Device,
) -> Node {
    device(
        directory,
        43,
        EmbeddedVeraDevice::Backup {
            record: deployment.record().to_vec(),
            active: laptop.address,
            switching: Some(Switching::new(key.clone(), vec![laptop])),
        },
    )
    .await
}

/// A document `writer` creates under a new policy, once `reader` verifies it.
async fn shared_document(writer: &Node, reader: &Node) -> (String, String) {
    let owner = identity::Did::new(writer.vera_acp().unwrap().self_did().unwrap()).unwrap();
    let policy = writer
        .vera_acp()
        .unwrap()
        .add_policy(owner.as_str(), POLICY, None)
        .await
        .expect("policy");
    writer
        .add_collection(&users(&policy))
        .await
        .expect("collection");
    let document = created(writer.execute_request(create_user("first", &owner)).await);
    eventually("the backup reads the policy", || async {
        reader.add_collection(&users(&policy)).await.is_ok()
    })
    .await;
    eventually("the backup verifies the document", || async {
        reads_doc(reader, &owner, &policy, &document).await
    })
    .await;
    (policy, document)
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn a_backup_added_at_runtime_catches_up_and_a_removed_one_is_cut_off() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        let deployment = listing(&[&keys[0]]).deal(PICKED).expect("deployment");
        let laptop = laptop(directories[0].path(), &deployment, &keys[0]).await;
        let address = bound(&laptop);
        assert_ne!(address.port(), 0, "the port the system chose");

        // The phone's address is a placeholder until its node binds one: the
        // laptop takes it by key, and is told where it bound once it runs.
        let phone_device = Device {
            key: keys[1].public_key(),
            address: NOBODY,
        };
        assert_eq!(
            refusal(
                laptop
                    .set_embedded_vera_devices(vec![Device {
                        key: keys[0].public_key(),
                        address,
                    }])
                    .await
            )
            .to_string(),
            DeviceRefusal::ListsItself.to_string()
        );
        assert!(matches!(
            refusal(
                laptop
                    .set_embedded_vera_devices(vec![phone_device.clone(), phone_device.clone()])
                    .await
            ),
            DeviceRefusal::Duplicate(_)
        ));
        laptop
            .set_embedded_vera_devices(vec![phone_device])
            .await
            .expect("the phone is listed");

        let phone = phone(
            directories[1].path(),
            &deployment,
            &keys[1],
            Device {
                key: keys[0].public_key(),
                address,
            },
        )
        .await;
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: bound(&phone),
            }])
            .await
            .expect("the phone is reached where it bound");
        shared_document(&laptop, &phone).await;

        laptop
            .set_embedded_vera_devices(Vec::new())
            .await
            .expect("the phone is removed");
        // The removal returned once Vera replaced the admitted devices, so
        // a block still on its way to the phone is below the one the policy
        // is finalized in.
        let owner = identity::Did::new(laptop.vera_acp().unwrap().self_did().unwrap()).unwrap();
        laptop
            .vera_acp()
            .unwrap()
            .add_policy(owner.as_str(), POLICY, None)
            .await
            .expect("a policy finalized after the removal");
        let finalized = height(&laptop).await;
        edge::testing::edge().sleep(CUT_OFF).await;
        let reached = height(&phone).await;
        assert!(
            reached < finalized,
            "the removed phone reached {reached}; the laptop finalized {finalized} after the removal"
        );

        phone.shutdown().await.expect("phone shutdown");
        laptop.shutdown().await.expect("laptop shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn a_device_list_set_at_runtime_outlives_a_handover_and_its_return() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        let deployment = listing(&[&keys[0], &keys[1]])
            .deal(PICKED)
            .expect("deployment");
        let laptop = laptop(directories[0].path(), &deployment, &keys[0]).await;
        let address = bound(&laptop);
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: NOBODY,
            }])
            .await
            .expect("the phone is listed");
        let phone = phone(
            directories[1].path(),
            &deployment,
            &keys[1],
            Device {
                key: keys[0].public_key(),
                address,
            },
        )
        .await;
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: bound(&phone),
            }])
            .await
            .expect("the phone is reached where it bound");
        let (policy, _) = shared_document(&laptop, &phone).await;

        // The laptop follows the phone at the address the list gave it, and
        // keeps the phone listed: it holds the term now.
        let successor = keys[1].public_key();
        let change = until_settled(|| vera(&laptop).hand_over(&successor)).await;
        let certificate = certify(change);
        phone
            .take_over_embedded_vera(deployment.keys().clone(), certificate.clone())
            .await
            .expect("the phone takes over");
        let discarded = vera(&laptop).follow(certificate).await.expect("follow");
        assert!(discarded.is_empty(), "a handover voids nothing");
        assert!(!vera(&laptop).is_active().await);
        assert_eq!(laptop.embedded_vera_consensus_addr(), Some(address));
        assert!(matches!(
            refusal(laptop.set_embedded_vera_devices(Vec::new()).await),
            DeviceRefusal::Holder(_)
        ));

        // Back to the laptop: started again as the active device, it admits
        // the phone from the list it was given while it ran.
        let successor = keys[0].public_key();
        let change = until_settled(|| vera(&phone).hand_over(&successor)).await;
        let certificate = certify(change);
        laptop
            .take_over_embedded_vera(deployment.keys().clone(), certificate.clone())
            .await
            .expect("the laptop takes over again");
        vera(&phone).follow(certificate).await.expect("follow");
        assert!(vera(&laptop).is_active().await);
        let owner = identity::Did::new(laptop.vera_acp().unwrap().self_did().unwrap()).unwrap();
        let later = created(laptop.execute_request(create_user("later", &owner)).await);
        eventually("the phone follows the laptop again", || async {
            reads_doc(&phone, &owner, &policy, &later).await
        })
        .await;

        // Over to the phone once more: the refused change left the list the
        // laptop's slot records as it was, so the laptop finds the phone in
        // it and runs as its backup.
        let successor = keys[1].public_key();
        let change = until_settled(|| vera(&laptop).hand_over(&successor)).await;
        let certificate = certify(change);
        phone
            .take_over_embedded_vera(deployment.keys().clone(), certificate.clone())
            .await
            .expect("the phone takes over again");
        vera(&laptop).follow(certificate).await.expect("follow");
        assert!(!vera(&laptop).is_active().await);

        phone.shutdown().await.expect("phone shutdown");
        laptop.shutdown().await.expect("laptop shutdown");
    })
    .unwrap();
}

/// A device whose host holds the key material and passes no switching is a
/// lone validator: a device listed at runtime is refused, and the node goes
/// on finalizing.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn a_host_held_lone_validator_refuses_devices_and_runs_on() {
    workers::block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let deployment = identity().deal(PICKED).expect("deployment");
        let alone = device(
            directory.path(),
            42,
            EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment),
                switching: None,
            },
        )
        .await;
        let other = Device {
            key: DeviceKey::generate().unwrap().public_key(),
            address: NOBODY,
        };
        assert!(matches!(
            refusal(alone.set_embedded_vera_devices(vec![other]).await),
            DeviceRefusal::NotSwitching
        ));

        let before = height(&alone).await;
        let owner = identity::Did::new(alone.vera_acp().unwrap().self_did().unwrap()).unwrap();
        alone
            .vera_acp()
            .unwrap()
            .add_policy(owner.as_str(), POLICY, None)
            .await
            .expect("a policy finalized after the refusal");
        assert!(height(&alone).await > before);
        alone.shutdown().await.expect("shutdown");
    })
    .unwrap();
}
