//! The account's device list in the deployment's state, who approves a
//! switch of the active device, and a backup that finds an active device
//! that moved.
//!
//! The account key administers the deployment: it lists and removes
//! devices, and enrolls the voter key a device generated itself. Two listed devices approve a handover between them; a device
//! left alone takes over only with the account key's approval. A backup
//! keeps the address its active device announced when that device started
//! elsewhere, and dials it after its own restart.

use std::path::Path;
use std::time::Duration;

use defra_node::vera_embedded::{
    Device, DeviceChange, DeviceKey, Error as VeraError, SignedAdministrativeRequest, Switching,
    TermError, TermRefusal,
};
use defra_node::{EmbeddedVeraDevice, Error, Node};
use vera::vera_rs::RpcTransport as _;
use vera_client::administration::approve_administration;

use super::now;
use super::switching::{
    account, approved_by, bound, certify, device, eventually, until_settled, vera, NOBODY, PATIENCE,
};

/// The finalized height of `node`'s own Vera node.
async fn height(node: &Node) -> u64 {
    let status = vera(node)
        .transport(Duration::from_secs(10))
        .call("vera_nodeStatus", serde_json::json!([]), 1 << 20)
        .await
        .expect("node status");
    status["finalizedHeight"].as_u64().unwrap_or(0)
}

/// Waits until `backup` holds every block `active` finalized so far.
async fn caught_up(backup: &Node, active: &Node) {
    let reached = height(active).await;
    eventually("the backup catches up", || async {
        height(backup).await >= reached
    })
    .await;
}

/// `change` to the device list, approved by the account key and sent
/// through `node`.
async fn administer(node: &Node, change: DeviceChange) -> SignedAdministrativeRequest {
    let request = vera(node)
        .device_request(change, now() + 300)
        .await
        .expect("request");
    let approval = approve_administration(&request, 0, &account()).expect("approval");
    let signed = SignedAdministrativeRequest {
        request,
        approvals: vec![approval],
    };
    vera(node).administer(&signed).await.expect("applied");
    signed
}

/// Has the account key enroll the voter key `phone` generated in its own
/// directory, sent through `laptop`, and drives `laptop`'s blocks into the
/// next epoch, from which the key counts. Each policy the laptop creates is
/// a block.
async fn enroll_voter(laptop: &Node, phone: &Node) {
    caught_up(phone, laptop).await;
    let identity = vera(phone).identity().await.unwrap();
    let device: [u8; 32] = identity.as_ref().try_into().unwrap();
    assert!(vera(laptop).device_voter(&device).await.unwrap().is_none());
    let request = vera(phone)
        .voter_enrollment_request(now() + 300)
        .await
        .expect("enrollment request");
    let approval = approve_administration(&request, 0, &account()).expect("approval");
    vera(laptop)
        .administer(&SignedAdministrativeRequest {
            request,
            approvals: vec![approval],
        })
        .await
        .expect("enrolled");
    let next =
        (height(laptop).await / super::home::BLOCKS_PER_EPOCH + 1) * super::home::BLOCKS_PER_EPOCH;
    let owner = laptop.vera_acp().unwrap().self_did().unwrap();
    let deadline = std::time::Instant::now() + PATIENCE;
    while height(laptop).await <= next {
        assert!(std::time::Instant::now() < deadline, "the next epoch");
        laptop
            .vera_acp()
            .unwrap()
            .add_policy(&owner, super::POLICY, None)
            .await
            .expect("a block");
    }
    caught_up(phone, laptop).await;
    let key = vera(laptop).device_voter(&device).await.unwrap().unwrap();
    assert_eq!(vera(phone).device_voter(&device).await.unwrap(), Some(key));
    assert_eq!(
        vera(laptop)
            .successor_voter(&identity, height(laptop).await)
            .await
            .unwrap(),
        Some(true)
    );
    let unlisted = DeviceKey::generate().unwrap().public_key();
    assert_eq!(
        vera(laptop)
            .successor_voter(&unlisted, height(laptop).await)
            .await
            .unwrap(),
        Some(false)
    );
    assert_eq!(
        vera(laptop)
            .successor_voter(&identity, u64::MAX)
            .await
            .unwrap(),
        None
    );
}

/// Whether `node`'s state lists `key` and has not removed it.
async fn lists(node: &Node, key: &DeviceKey) -> bool {
    let listed = <[u8; 32]>::try_from(key.public_key().as_ref()).unwrap();
    vera(node)
        .devices()
        .await
        .expect("device list")
        .listed()
        .any(|device| device == listed)
}

/// The laptop, the deployment's active device, on a port the system picks.
async fn active(directory: &Path, deployment: &[u8], key: &DeviceKey, other: Device) -> Node {
    device(
        directory,
        42,
        EmbeddedVeraDevice::Active {
            record: Some(deployment.to_vec()),
            switching: Some(Switching::new(key.clone(), vec![other])),
        },
    )
    .await
}

/// The phone, a backup of the device at `other`, on a port the system
/// picks.
async fn backup(directory: &Path, deployment: &[u8], key: &DeviceKey, other: Device) -> Node {
    device(
        directory,
        43,
        EmbeddedVeraDevice::Backup {
            record: deployment.to_vec(),
            active: other.address,
            switching: Some(Switching::new(key.clone(), vec![other])),
        },
    )
    .await
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
fn the_account_key_lists_a_device_and_two_devices_approve_a_handover() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        // The laptop deals the deployment and lists itself; its host names
        // the phone, which catches up before any block lists it.
        let deployment = super::home::deal(&[(&keys[0], directories[0].path())]);
        let laptop = active(
            directories[0].path(),
            &deployment,
            &keys[0],
            Device {
                key: keys[1].public_key(),
                address: NOBODY,
            },
        )
        .await;
        let phone = backup(
            directories[1].path(),
            &deployment,
            &keys[1],
            Device {
                key: keys[0].public_key(),
                address: bound(&laptop),
            },
        )
        .await;
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: bound(&phone),
            }])
            .await
            .expect("the laptop reaches the phone where it bound");
        caught_up(&phone, &laptop).await;
        assert!(lists(&laptop, &keys[0]).await && !lists(&laptop, &keys[1]).await);
        let successor = keys[1].public_key();
        match vera(&laptop).hand_over(&successor).await {
            Err(VeraError::Host(error)) => {
                assert!(
                    matches!(error.term_refusal(), Some(TermRefusal::UnknownDevice(_))),
                    "{error}"
                );
                assert!(error.node_runs());
            }
            other => panic!("expected an unknown-device refusal, got {other:?}"),
        }

        // The account key lists the phone, and both devices hold the list.
        let added = administer(&laptop, DeviceChange::Add(successor.clone())).await;
        assert!(lists(&laptop, &keys[1]).await);
        eventually("the phone reads the list", || async {
            lists(&phone, &keys[1]).await
        })
        .await;
        vera(&laptop)
            .administer(&added)
            .await
            .expect("a resend of an applied request returns as applied");
        assert!(lists(&laptop, &keys[1]).await, "a request applies once");

        // The phone votes under its own voter key, which the account key
        // enrolls; it counts from the next epoch, and the handover waits
        // for it.
        enroll_voter(&laptop, &phone).await;

        // The two devices approve the handover between them: a majority of
        // two listed devices is both.
        let change = until_settled(|| vera(&laptop).hand_over(&successor)).await;
        for node in [&laptop, &phone] {
            let required = vera(node).term_approvals_required(&change).await;
            assert_eq!(required.expect("approval count"), 2);
        }
        let again = vera(&laptop).approve_term(&change).await.expect("approval");
        let certificate = approved_by(change, &[&laptop, &phone]).await;
        assert!(
            certificate.devices.contains(&again),
            "the same approval again"
        );
        // A device approves one change per term.
        let mut other = change;
        other.cut.height -= 1;
        match vera(&phone).approve_term(&other).await {
            Err(VeraError::Host(error)) => {
                assert!(
                    matches!(
                        error.term_refusal(),
                        Some(TermRefusal::Approved(approved)) if **approved == change
                    ),
                    "{error}"
                );
                assert!(error.node_runs());
            }
            other => panic!("expected a second-approval refusal, got {other:?}"),
        }
        phone
            .take_over_embedded_vera(certificate.clone())
            .await
            .expect("take-over");
        let discarded = vera(&laptop).follow(certificate).await.expect("follow");
        assert!(discarded.is_empty(), "a handover voids nothing");
        assert!(vera(&phone).is_active().await && !vera(&laptop).is_active().await);
        assert_eq!(vera(&laptop).term().await.unwrap(), 1);

        phone.shutdown().await.expect("phone shutdown");
        laptop.shutdown().await.expect("laptop shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
fn the_last_device_takes_over_with_the_account_key_and_removes_the_lost_one() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        let deployment = super::home::deal(&[
            (&keys[0], directories[0].path()),
            (&keys[1], directories[1].path()),
        ]);
        let laptop = active(
            directories[0].path(),
            &deployment,
            &keys[0],
            Device {
                key: keys[1].public_key(),
                address: NOBODY,
            },
        )
        .await;
        let phone = backup(
            directories[1].path(),
            &deployment,
            &keys[1],
            Device {
                key: keys[0].public_key(),
                address: bound(&laptop),
            },
        )
        .await;
        laptop
            .set_embedded_vera_devices(vec![Device {
                key: keys[1].public_key(),
                address: bound(&phone),
            }])
            .await
            .expect("the laptop reaches the phone where it bound");
        caught_up(&phone, &laptop).await;

        // The laptop is lost. The phone alone does not approve its own
        // take-over; the account key does.
        laptop.shutdown().await.expect("laptop shutdown");
        drop(laptop);
        let change = until_settled(|| vera(&phone).takeover_change()).await;
        let alone = approved_by(change, &[&phone]).await;
        match phone.take_over_embedded_vera(alone).await {
            Err(Error::EmbeddedVera(VeraError::Host(error))) => {
                assert!(
                    matches!(
                        error.term_refusal(),
                        Some(TermRefusal::Certificate(TermError::Devices { required: 2 }))
                    ),
                    "{error}"
                );
                assert!(error.node_runs());
            }
            other => panic!("one device approved the take-over by itself: {other:?}"),
        }
        phone
            .take_over_embedded_vera(certify(change))
            .await
            .expect("take-over");
        assert!(vera(&phone).is_active().await);

        // The account key removes the lost laptop from the list.
        administer(&phone, DeviceChange::Remove(keys[0].public_key())).await;
        assert!(!lists(&phone, &keys[0]).await && lists(&phone, &keys[1]).await);
        let removed = <[u8; 32]>::try_from(keys[0].public_key().as_ref()).unwrap();
        let devices = vera(&phone).devices().await.expect("device list");
        assert!(devices
            .get(&removed)
            .is_some_and(|entry| entry.removed.is_some()));

        phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
fn a_backup_dials_the_address_its_active_device_moved_to_after_its_own_restart() {
    workers::block_on(async {
        let edge = edge::testing::edge();
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let keys = [
            DeviceKey::generate().unwrap(),
            DeviceKey::generate().unwrap(),
        ];
        let deployment = super::home::deal(&[
            (&keys[0], directories[0].path()),
            (&keys[1], directories[1].path()),
        ]);
        let phone_at = |address| Device {
            key: keys[1].public_key(),
            address,
        };
        let laptop_at = |address| Device {
            key: keys[0].public_key(),
            address,
        };
        let laptop = active(
            directories[0].path(),
            &deployment,
            &keys[0],
            phone_at(NOBODY),
        )
        .await;
        let first = bound(&laptop);
        let phone = backup(
            directories[1].path(),
            &deployment,
            &keys[1],
            laptop_at(first),
        )
        .await;
        laptop
            .set_embedded_vera_devices(vec![phone_at(bound(&phone))])
            .await
            .expect("the laptop reaches the phone where it bound");
        caught_up(&phone, &laptop).await;
        assert_eq!(
            edge.timeout(PATIENCE, vera(&phone).wait_for_active_address())
                .await
                .expect("the laptop announces itself to the phone"),
            Some(first)
        );

        // The laptop starts again on a port the system picks: the port it had
        // is free and another test may hold it by now. It finds the phone at
        // the address its host has for it, and the phone records where it
        // moved. `active_moved` resolves only for an address other than the
        // one the phone dials, so the wait itself proves the laptop moved,
        // and a port the system handed back would fail it at the deadline.
        laptop.shutdown().await.expect("laptop shutdown");
        drop(laptop);
        let laptop = active(
            directories[0].path(),
            &deployment,
            &keys[0],
            phone_at(bound(&phone)),
        )
        .await;
        let moved = bound(&laptop);
        assert_ne!(moved, first, "the laptop moved to another port");
        let announced = edge
            .timeout(PATIENCE, vera(&phone).active_moved())
            .await
            .expect("the laptop is found within the patience")
            .expect("the phone runs")
            .expect("recorded");
        assert_eq!(announced, moved);
        assert_ne!(announced, first, "the laptop announced the port it left");
        let record: serde_json::Value = serde_json::from_slice(
            &std::fs::read(directories[1].path().join("vera/host-active.json")).expect("record"),
        )
        .expect("record");
        assert_eq!(
            record["announced"],
            moved.to_string(),
            "recorded before it is reported"
        );

        // The phone starts again on another port too, so the laptop no
        // longer reaches it, with its host's configuration still naming the
        // laptop's first address. It dials the recorded one.
        phone.shutdown().await.expect("phone shutdown");
        drop(phone);
        let phone = backup(
            directories[1].path(),
            &deployment,
            &keys[1],
            laptop_at(first),
        )
        .await;
        let owner = identity::Did::new(laptop.vera_acp().unwrap().self_did().unwrap()).unwrap();
        laptop
            .vera_acp()
            .unwrap()
            .add_policy(owner.as_str(), super::POLICY, None)
            .await
            .expect("a policy finalized after the phone restarted");
        caught_up(&phone, &laptop).await;
        // The laptop announces itself to a connected device every few
        // seconds, so the restarted phone may catch up before it is told.
        assert_eq!(
            edge.timeout(PATIENCE, vera(&phone).wait_for_active_address())
                .await
                .expect("the restarted phone is told the moved address"),
            Some(moved)
        );

        phone.shutdown().await.expect("phone shutdown");
        laptop.shutdown().await.expect("laptop shutdown");
    })
    .unwrap();
}
