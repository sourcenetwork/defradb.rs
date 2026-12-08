//! A switch that does not complete: a stop that begins during it, and a
//! take-over whose start fails once the backup stopped for it, which the
//! host completes in place.
//!
//! Both start a laptop, active, and a phone, its backup; the laptop then
//! stops without a handover and the phone takes the deployment over from its
//! own newest block.

use std::time::Duration;

use defra_node::vera_embedded::{
    Error, HostConfig, HostError, HostedNode, SoloDeployment, TermCertificate,
};
use defra_node::{EmbeddedVeraDevice, Node};
use serde_json::Value;
use vera::vera_rs::RpcTransport as _;

use super::switching::{
    certify, device, free_address, identity, listing, pair, until_settled, vera, Paired, PATIENCE,
};

/// The phone, a backup of the laptop, once the laptop stopped, with the
/// certificate of the phone's take-over and the deployment's key material.
struct Stranded {
    directory: tempfile::TempDir,
    phone: Node,
    paired: Paired,
    deployment: SoloDeployment,
    certificate: TermCertificate,
}

async fn stranded() -> Stranded {
    let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [laptop_device, phone_device] = pair();
    let deployment = listing(&[&laptop_device.key, &phone_device.key])
        .deal(laptop_device.listen)
        .expect("deployment");
    let laptop = device(
        directories[0].path(),
        42,
        laptop_device.listen,
        EmbeddedVeraDevice::Active {
            deployment: Box::new(deployment.clone()),
            switching: laptop_device.switching(),
        },
    )
    .await;
    let phone = device(
        directories[1].path(),
        43,
        phone_device.listen,
        EmbeddedVeraDevice::Backup {
            record: deployment.record().to_vec(),
            active: laptop_device.listen,
            switching: phone_device.switching(),
        },
    )
    .await;
    laptop.shutdown().await.expect("laptop shutdown");
    drop(laptop);
    let change = until_settled(|| vera(&phone).takeover_change()).await;
    let [_, directory] = directories;
    Stranded {
        directory,
        phone,
        paired: phone_device,
        deployment,
        certificate: certify(change),
    }
}

fn active(stranded: &Stranded) -> EmbeddedVeraDevice {
    EmbeddedVeraDevice::Active {
        deployment: Box::new(stranded.deployment.clone()),
        switching: stranded.paired.switching(),
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_stop_during_a_switch_starts_no_node() {
    workers::block_on(async {
        let stranded = stranded().await;
        let edge = edge::testing::edge();
        let switching = vera(&stranded.phone).take_over(
            stranded.deployment.keys().clone(),
            stranded.certificate.clone(),
        );
        let stopping = async {
            edge.sleep(Duration::from_millis(20)).await;
            stranded.phone.shutdown().await
        };
        let (switched, stopped) = futures::join!(switching, stopping);
        stopped.expect("phone shutdown");
        match switched {
            Ok(()) | Err(Error::Host(HostError::NotRunning)) => {}
            Err(error) => panic!("the switch ended otherwise: {error}"),
        }
        let hosted = vera(&stranded.phone);
        assert!(matches!(
            hosted.term().await,
            Err(Error::Host(HostError::NotRunning))
        ));
        assert!(!hosted.is_active().await);
        assert!(matches!(
            hosted.complete_switch().await,
            Err(Error::Host(HostError::NotRunning))
        ));
        assert!(matches!(
            hosted.restart(active(&stranded)).await,
            Err(Error::Host(HostError::NotRunning))
        ));

        // No node the switch started outlived the stop: its directory is
        // free for the next node, in whichever role the interrupted switch
        // left it.
        let start = |device| HostConfig {
            transport: Default::default(),
            data_dir: stranded.directory.path().join("vera"),
            deployment: identity(),
            device,
            listen: stranded.paired.listen,
            dialable: None,
            start_deadline: Duration::from_secs(30),
            stop_deadline: Duration::from_secs(30),
        };
        let next = match HostedNode::start(start(active(&stranded)), &edge).await {
            Ok(node) => node,
            Err(Error::Host(error)) if error.term_refusal().is_some() => HostedNode::start(
                start(EmbeddedVeraDevice::Backup {
                    record: stranded.deployment.record().to_vec(),
                    active: free_address(),
                    switching: stranded.paired.switching(),
                }),
                &edge,
            )
            .await
            .expect("the backup starts again"),
            Err(error) => panic!("the directory is still held: {error}"),
        };
        next.stop().await.expect("stop");
    })
    .unwrap();
}

/// A stop that begins while the switch waits for the backup's thread, or
/// for the thread of the node it launched, says it stopped only once no
/// Vera node thread holds the directory: the directory is free the moment
/// it returns.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_stop_during_a_switch_waits_for_the_node() {
    workers::block_on(async {
        let stranded = stranded().await;
        let edge = edge::testing::edge();
        let hosted = vera(&stranded.phone);
        let switching = hosted.take_over(
            stranded.deployment.keys().clone(),
            stranded.certificate.clone(),
        );
        let stopping = async {
            edge.sleep(Duration::from_millis(20)).await;
            let stopped = hosted.stop().await;
            let probe = HostedNode::resume_stopped(&HostConfig {
                transport: Default::default(),
                data_dir: stranded.directory.path().join("vera"),
                deployment: identity(),
                device: active(&stranded),
                listen: stranded.paired.listen,
                dialable: None,
                start_deadline: Duration::from_secs(30),
                stop_deadline: Duration::from_secs(30),
            });
            (stopped, probe)
        };
        let (_switched, (stopped, probe)) = futures::join!(switching, stopping);
        stopped.expect("stop");
        if let Err(error) = &probe {
            assert!(
                !error.to_string().contains("is in use"),
                "the stop returned while a Vera node still holds the directory: {error}"
            );
        }
        stranded.phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_failed_take_over_is_completed_in_place() {
    workers::block_on(async {
        let stranded = stranded().await;
        let hosted = vera(&stranded.phone);

        // Keys of another deployment pass the certificate's check, and the
        // backup stops for the switch; the node they would start is refused.
        let other = identity().deal(free_address()).expect("other deployment");
        let failed = hosted
            .take_over(other.keys().clone(), stranded.certificate.clone())
            .await
            .expect_err("a start with another deployment's keys fails");
        assert!(matches!(&failed, Error::Host(error) if !error.node_runs()), "{failed}");
        assert!(matches!(hosted.term().await, Err(Error::Host(HostError::NotRunning))));
        assert!(!hosted.is_active().await);

        // A follow of the laptop finds no node to switch and leaves the
        // device the take-over recorded.
        let switching = stranded.paired.switching().expect("switching");
        let laptop: [u8; 32] = switching.devices[0]
            .key
            .as_ref()
            .try_into()
            .expect("a transport key");
        let mut to_laptop = stranded.certificate.change;
        to_laptop.holder = laptop.into();
        assert!(matches!(
            hosted.follow(certify(to_laptop)).await,
            Err(Error::Host(HostError::NotRunning))
        ));

        // Completing the switch asks again with the same keys, and fails the
        // same way; the slot stays empty.
        let again = hosted
            .complete_switch()
            .await
            .expect_err("the same keys fail again");
        assert!(matches!(&again, Error::Host(error) if !error.node_runs()), "{again}");
        assert!(
            matches!(again, Error::Host(HostError::Start(_))),
            "the take-over's keys are asked again: {again}"
        );

        // Started in place with the deployment's own keys, the phone is the
        // active device of the term the certificate started, behind the same
        // transports.
        hosted
            .restart(active(&stranded))
            .await
            .expect("the phone starts as the active device");
        assert!(hosted.is_active().await);
        assert_eq!(
            hosted.term().await.unwrap(),
            stranded.certificate.change.term
        );
        assert!(matches!(
            hosted.restart(active(&stranded)).await,
            Err(Error::Host(HostError::Running))
        ));
        let owner = stranded.phone.vera_acp().unwrap().self_did().unwrap();
        stranded
            .phone
            .vera_acp()
            .unwrap()
            .add_policy(&owner, super::POLICY, None)
            .await
            .expect("the provider reaches the restarted node");

        // A refused switch leaves the node running: the phone cannot follow a
        // term it holds itself.
        let refused = hosted
            .follow(stranded.certificate.clone())
            .await
            .expect_err("a device does not follow itself");
        assert!(
            matches!(&refused, Error::Host(error) if error.term_refusal().is_some() && error.node_runs()),
            "{refused}"
        );
        assert!(hosted.is_active().await);

        stranded.phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

/// A caller that drops a take-over once the backup it replaces has stopped
/// finds the slot settled: empty and naming the take-over's device, which
/// completes the switch, or holding the new node in the role it runs.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_dropped_switch_leaves_a_recoverable_slot() {
    workers::block_on(async {
        let edge = edge::testing::edge();
        let stranded = stranded().await;
        let hosted = vera(&stranded.phone);
        let probe = hosted.transport(Duration::from_secs(1));
        probe
            .call("vera_nodeStatus", Value::Null, 4096)
            .await
            .expect("the backup serves");
        {
            let switching = hosted.take_over(
                stranded.deployment.keys().clone(),
                stranded.certificate.clone(),
            );
            // The backup's method table closes as its thread ends: after the
            // take-over accepted the certificate and told the backup to stop,
            // and before it points the transports at the node it starts.
            let halted = async {
                while probe
                    .call("vera_nodeStatus", Value::Null, 4096)
                    .await
                    .is_ok()
                {
                    edge.sleep(Duration::from_millis(2)).await;
                }
            };
            let halted = edge.timeout(PATIENCE, halted);
            futures::pin_mut!(switching, halted);
            match futures::future::select(switching, halted).await {
                futures::future::Either::Left((switched, _)) => {
                    panic!("the take-over ended before the backup stopped: {switched:?}")
                }
                futures::future::Either::Right((halted, _)) => {
                    halted.expect("the backup stops for the take-over");
                }
            }
        }

        match hosted.term().await {
            Err(Error::Host(HostError::NotRunning)) => hosted
                .complete_switch()
                .await
                .expect("the dropped take-over is completed"),
            Ok(_) => {}
            Err(error) => panic!("could not inspect the slot: {error}"),
        }
        assert!(
            hosted.is_active().await,
            "the slot names the take-over's role"
        );
        assert!(
            hosted.export().await.is_ok(),
            "the node runs as the active device"
        );
        assert_eq!(
            hosted.term().await.expect("the node runs"),
            stranded.certificate.change.term
        );
        stranded.phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

/// A follow whose node starts as the certificate's backup, then fails to read
/// its discarded report, leaves that backup in the slot and behind the
/// transports. The error reports that the node still runs.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_failed_follow_report_leaves_the_started_backup_running() {
    workers::block_on(async {
        let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
        let [laptop_device, phone_device] = pair();
        let deployment = listing(&[&laptop_device.key, &phone_device.key])
            .deal(laptop_device.listen)
            .expect("deployment");
        let laptop = device(
            directories[0].path(),
            42,
            laptop_device.listen,
            EmbeddedVeraDevice::Active {
                deployment: Box::new(deployment.clone()),
                switching: laptop_device.switching(),
            },
        )
        .await;
        let phone = device(
            directories[1].path(),
            43,
            phone_device.listen,
            EmbeddedVeraDevice::Backup {
                record: deployment.record().to_vec(),
                active: laptop_device.listen,
                switching: phone_device.switching(),
            },
        )
        .await;

        let successor = phone_device.key.public_key();
        let change = until_settled(|| vera(&laptop).hand_over(&successor)).await;
        let certificate = certify(change);
        std::fs::write(
            directories[0]
                .path()
                .join("vera/discarded-submissions.json"),
            b"{",
        )
        .expect("malformed discarded report");

        let failed = vera(&laptop)
            .follow(certificate.clone())
            .await
            .expect_err("the discarded report is malformed");
        assert!(
            matches!(&failed, Error::Host(error) if error.node_runs()),
            "{failed}"
        );
        assert!(!vera(&laptop).is_active().await);
        assert_eq!(
            vera(&laptop).term().await.expect("the backup runs"),
            certificate.change.term
        );

        let status: Value = vera(&laptop)
            .transport(PATIENCE)
            .call("vera_nodeStatus", Value::Null, 4096)
            .await
            .expect("the transports reach the started backup");
        assert!(status.is_object(), "{status}");

        laptop.shutdown().await.expect("laptop shutdown");
        phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}
