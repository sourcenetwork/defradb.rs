//! A switch that does not complete: a stop that begins during it, and a
//! take-over dropped once the backup stopped for it, which the host
//! completes in place.
//!
//! Both start a laptop, active, and a phone, its backup; the laptop then
//! stops without a handover and the phone takes the deployment over from its
//! own newest block.

use std::time::{Duration, Instant};

use defra_node::vera_embedded::{
    Error, HostConfig, HostError, HostTransport, HostedNode, TermCertificate,
};
use defra_node::{
    EmbeddedVeraActor, EmbeddedVeraConfig, EmbeddedVeraDevice, EmbeddedVeraTransport, Node,
};
use serde_json::Value;
use vera::vera_rs::RpcTransport as _;

use super::switching::{
    certify, identity, pair, paired_devices, until_settled, vera, Paired, NOBODY, PATIENCE,
};

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn offline_recovery_refuses_a_backup_without_switching() {
    workers::block_on(async {
        let directory = tempfile::tempdir().expect("recovery directory");
        let keyring = keyring::FileKeyring::open(directory.path().join("keys"), b"test-password")
            .expect("keyring");
        let config = defra_node::EmbeddedVeraConfig {
            transport: Default::default(),
            data_dir: directory.path().join("vera"),
            deployment: identity(),
            device: EmbeddedVeraDevice::Backup {
                record: Vec::new(),
                active: NOBODY,
                switching: None,
            },
            listen: edge::testing::reserved_loopback(),
            dialable: None,
            start_deadline: PATIENCE,
            stop_deadline: Duration::from_secs(30),
            actor: defra_node::EmbeddedVeraActor::Secp256k1Key(vec![4; 32].into()),
            rpc_listen: None,
            worker_dir: directory.path().join("worker"),
            keyring: std::sync::Arc::new(keyring),
            tuning: Default::default(),
        };
        let edge = edge::testing::edge();
        assert!(matches!(
            defra_node::EmbeddedVeraRecovery::open(&config, &edge).await,
            Err(defra_node::Error::EmbeddedVeraRecoveryRequiresHome)
        ));
        assert!(!config.data_dir.exists());
    })
    .unwrap();
}

/// A reopening backup that asks the device it follows waits three seconds
/// for committees and thirty for an answer when nobody is there.
const ASKING: Duration = Duration::from_secs(33);

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn offline_recovery_opens_without_waiting_for_absent_active_and_takes_over() {
    workers::block_on(async {
        let stranded = stranded().await;
        stranded.phone.shutdown().await.expect("phone shutdown");

        let keyring =
            keyring::FileKeyring::open(stranded.directory.path().join("keys"), b"test-password")
                .expect("keyring");
        let switching = stranded.paired.switching().expect("switching");
        let laptop = switching.devices[0].address;
        let config = EmbeddedVeraConfig {
            transport: EmbeddedVeraTransport::Provided(HostTransport {
                proof_rpc: Some("http://127.0.0.1:1/".to_owned()),
                ..Default::default()
            }),
            data_dir: stranded.directory.path().join("vera"),
            deployment: identity(),
            device: EmbeddedVeraDevice::Backup {
                record: stranded.deployment.clone(),
                active: laptop,
                switching: Some(switching),
            },
            listen: stranded.paired.listen,
            dialable: None,
            start_deadline: PATIENCE,
            stop_deadline: Duration::from_secs(30),
            actor: EmbeddedVeraActor::Secp256k1Key(vec![43; 32].into()),
            rpc_listen: None,
            worker_dir: stranded.directory.path().join("worker"),
            keyring: std::sync::Arc::new(keyring),
            tuning: Default::default(),
        };

        let edge = edge::testing::edge();
        let opening = Instant::now();
        let recovery = defra_node::EmbeddedVeraRecovery::open(&config, &edge)
            .await
            .expect("offline recovery opens");
        let opened = opening.elapsed();
        assert!(
            opened < ASKING / 2,
            "offline recovery waited {opened:?} for an absent active device"
        );

        let change = until_settled(|| recovery.host().takeover_change()).await;
        assert_eq!(change.term, 1);
        recovery
            .host()
            .take_over(certify(change))
            .await
            .expect("offline recovery take over");
        assert!(recovery.host().is_active().await);
        assert_eq!(recovery.host().term().await.expect("term"), 1);
        recovery.close().await.expect("close recovery");
    })
    .unwrap();
}

/// The phone, a backup of the laptop, once the laptop stopped, with the
/// certificate of the phone's takeover and the public genesis record.
struct Stranded {
    directory: tempfile::TempDir,
    phone: Node,
    paired: Paired,
    deployment: Vec<u8>,
    certificate: TermCertificate,
}

async fn stranded() -> Stranded {
    let directories = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let mut pairing = pair();
    let deployment = super::home::deal(&[
        (&pairing[0].key, directories[0].path()),
        (&pairing[1].key, directories[1].path()),
    ]);
    let [laptop, phone] = paired_devices(
        [directories[0].path(), directories[1].path()],
        &mut pairing,
        &deployment,
        vera::AcpTuning::default(),
    )
    .await;
    laptop.shutdown().await.expect("laptop shutdown");
    drop(laptop);
    let change = until_settled(|| vera(&phone).takeover_change()).await;
    let [_, directory] = directories;
    Stranded {
        directory,
        phone,
        paired: pairing[1].clone(),
        deployment,
        certificate: certify(change),
    }
}

fn active(stranded: &Stranded) -> EmbeddedVeraDevice {
    EmbeddedVeraDevice::Active {
        record: Some(stranded.deployment.clone()),
        switching: stranded.paired.switching(),
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_stopped_takeover_restarts_with_the_devices_own_voter() {
    workers::block_on(async {
        let stranded = stranded().await;
        let hosted = vera(&stranded.phone);
        let address = stranded.phone.embedded_vera_consensus_addr();
        assert!(address.is_some());
        assert!(matches!(
            hosted.restart(active(&stranded)).await,
            Err(Error::Host(HostError::Running))
        ));

        let voters = stranded.directory.path().join("vera/mldsa65-voters");
        let withheld = stranded.directory.path().join("withheld-voters");
        std::fs::rename(&voters, &withheld).expect("set aside the phone's voter key");
        let failed = hosted.take_over(stranded.certificate.clone()).await;
        std::fs::rename(&withheld, &voters).expect("restore the phone's voter key");

        let error = failed.expect_err("the accepted takeover needs the local voter key");
        assert!(
            matches!(&error, Error::Host(error) if !error.node_runs()),
            "{error}"
        );

        // A follow of the laptop after the failed take-over finds no node to
        // switch, and leaves the slot for the restart below.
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

        hosted
            .restart(active(&stranded))
            .await
            .expect("restart with the phone's own voter");
        assert!(hosted.is_active().await);
        assert_eq!(hosted.term().await.expect("accepted term"), 1);
        assert_eq!(stranded.phone.embedded_vera_consensus_addr(), address);
        stranded.phone.shutdown().await.expect("phone shutdown");
    })
    .unwrap();
}

/// Runs the test body on an 8 MiB thread: its future embeds two node setups
/// and a shutdown, which is close to the 2 MiB a test thread starts with in
/// unoptimised builds.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn a_stop_during_a_switch_starts_no_node() {
    let thread = std::thread::Builder::new()
        .name("switch_recovery::a_stop_during_a_switch_starts_no_node".to_owned())
        .stack_size(8 * 1024 * 1024)
        .spawn(|| {
            workers::block_on(async {
                let stranded = stranded().await;
                let edge = edge::testing::edge();
                let switching = vera(&stranded.phone).take_over(stranded.certificate.clone());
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
                            record: stranded.deployment.clone(),
                            active: NOBODY,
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
        })
        .expect("test thread");
    if let Err(panic) = thread.join() {
        std::panic::resume_unwind(panic);
    }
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
        let switching = hosted.take_over(stranded.certificate.clone());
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
            let switching = hosted.take_over(stranded.certificate.clone());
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
        let mut pairing = pair();
        let deployment = super::home::deal(&[
            (&pairing[0].key, directories[0].path()),
            (&pairing[1].key, directories[1].path()),
        ]);
        let [laptop, phone] = paired_devices(
            [directories[0].path(), directories[1].path()],
            &mut pairing,
            &deployment,
            vera::AcpTuning::default(),
        )
        .await;

        let successor = pairing[1].key.public_key();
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
