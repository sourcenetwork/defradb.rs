//! A stop its caller drops before it returns, a stop that begins under a
//! change of the devices, the settings a configuration gives the node, and
//! a start beside a record of the active device's address it cannot read.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vera_node::{Device, DeviceKey, Switching};

use crate::Error;

use super::{device, release, Deployment, HostConfig, HostDevice, HostError, HostedNode};

fn config(directory: &Path) -> HostConfig {
    HostConfig {
        transport: Default::default(),
        data_dir: directory.to_path_buf(),
        deployment: Deployment {
            sealed_bulletin: false,
            chain_id: 9406,
            threshold: 1,
            operator_keys: vec![
                "0279be667ef9dcbbac55a06295ce870b07029bfcdb2dce28d959f2815b16f81798".to_owned(),
            ],
            created: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("clock after 1970")
                .as_secs(),
            policies: Vec::new(),
            devices: Vec::new(),
        },
        device: HostDevice::Alone,
        listen: "127.0.0.1:0".parse().expect("address"),
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(10),
    }
}

#[nuclei::test]
async fn a_retired_target_is_unroutable_and_cannot_restart_as_active() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let retirement = vera_node::PlannedVoterRetirement {
        term: 3,
        cut: vera_domain::TermCut {
            height: 127,
            block: alloy_primitives::B256::repeat_byte(9),
        },
        successor_epoch: 4,
    };

    // Hold the slot exclusively to check that the status and transport read
    // the retirement signal without waiting for a switch to release it.
    let replacing = host.held.replace().await;
    host.link.retire_fixture(retirement);
    assert_eq!(host.planned_retirement(), Some(retirement));
    assert!(host.link.rpc().is_none());
    assert!(!host.is_active().await);
    drop(replacing);

    assert!(matches!(
        host.complete_switch().await,
        Err(Error::Host(HostError::Retired(record))) if record == retirement
    ));
    assert!(matches!(
        host.restart(HostDevice::Alone).await,
        Err(Error::Host(HostError::Retired(record))) if record == retirement
    ));
    host.stop().await.expect("stop");
}

#[nuclei::test]
async fn follow_recovery_refuses_a_stopped_active_slot() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let node = host.held.replace().await.node.take().expect("active slot");
    node.stop().await.expect("stop");

    let error = host
        .complete_follow()
        .await
        .expect_err("backup-only restart");
    assert!(
        error.to_string().contains("no accepted backup role"),
        "{error}"
    );
    assert!(host.held.read().await.node.is_none());
    host.stop().await.expect("stop");
}

/// A cancelled `Node::shutdown` drops the stop while a call still reads
/// the node. The node it never reached is told to stop all the same, and
/// the directory is free once that call lets go.
#[nuclei::test]
async fn a_stop_dropped_while_a_call_reads_the_node_still_stops_it() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let reading = host.held.read().await;
    {
        let stopping = host.stop();
        futures::pin_mut!(stopping);
        assert!(
            futures::poll!(stopping.as_mut()).is_pending(),
            "the stop waits for the call"
        );
    }
    drop(reading);

    edge.timeout(
        Duration::from_secs(30),
        release::released(directory.path(), &edge),
    )
    .await
    .expect("the node's thread ends after the call let go")
    .expect("the directory's lock can be probed");
    assert!(host.held.read().await.node.is_none());
    host.stop()
        .await
        .expect("stopping again finds nothing running");
}

/// A stop that begins while a change of the devices waits for the slot drops
/// the change: once the slot is free the change does not ask Vera, and
/// reports the node as stopped.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn a_stop_begun_under_a_device_change_drops_the_change() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    let reading = host.held.read().await;
    {
        // A lone validator takes an empty list, so only the stop refuses it.
        let changing = host.set_devices(Vec::new());
        futures::pin_mut!(changing);
        assert!(
            futures::poll!(changing.as_mut()).is_pending(),
            "the change waits for the call"
        );
        host.stopping.set();
        drop(reading);
        let dropped = changing.await;
        assert!(
            matches!(dropped, Err(Error::Host(HostError::NotRunning))),
            "{dropped:?}"
        );
    }
    host.stop().await.expect("stop");
}

/// The announced address and the account's devices reach the node's
/// settings as the host configured them. An active device of a shared
/// deployment switches even while it lists no device, so one can be added
/// later; a host-held lone validator starts without switching, as a node
/// with no peers.
#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
fn the_announced_address_and_the_devices_reach_the_node() {
    let directory = tempfile::tempdir().unwrap();
    let mut config = config(directory.path());
    config.dialable = Some("192.0.2.7:7400".parse().expect("address"));
    let alone = device::settings(&config).expect("settings");
    assert_eq!(alone.p2p_dialable, config.dialable);
    assert!(alone.switching.is_none(), "a lone device does not switch");

    let deployment = config
        .deployment
        .deal("127.0.0.1:0".parse().expect("address"))
        .expect("deployment");
    config.device = HostDevice::Active {
        deployment: Box::new(deployment.clone()),
        switching: None,
    };
    let held = device::settings(&config).expect("settings");
    assert_eq!(held.p2p_dialable, config.dialable);
    assert!(
        held.switching.is_none(),
        "a host-held lone validator does not switch"
    );

    let key = DeviceKey::generate().expect("transport key");
    config.device = HostDevice::Active {
        deployment: Box::new(deployment.clone()),
        switching: Some(Switching::new(key.clone(), Vec::new())),
    };
    let active = device::settings(&config).expect("settings");
    assert_eq!(active.p2p_dialable, config.dialable);
    let switching = active.switching.expect("a shared device switches");
    assert!(switching.devices.is_empty());
    assert_eq!(switching.device_key.public_key(), key.public_key());

    let other = Device {
        key: DeviceKey::generate().expect("transport key").public_key(),
        address: "192.0.2.8:7400".parse().expect("address"),
    };
    config.device = HostDevice::Backup {
        record: deployment.record().to_vec(),
        active: "192.0.2.8:7400".parse().expect("address"),
        switching: Some(Switching::new(key, vec![other.clone()])),
    };
    let backup = device::settings(&config).expect("settings");
    assert_eq!(backup.p2p_dialable, config.dialable);
    assert_eq!(backup.switching.expect("switching").devices, vec![other]);
}

/// The record of where the active device moved is a backup's: a lone
/// validator starts past one it cannot read, and a backup's start fails,
/// with no node running.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
async fn an_unreadable_active_record_fails_only_a_backups_start() {
    let unreadable = |directory: &Path| {
        std::fs::write(directory.join("host-active.json"), b"{\"configured\":").expect("record");
    };
    let edge = edge::testing::edge();
    let alone = tempfile::tempdir().unwrap();
    unreadable(alone.path());
    let host = HostedNode::start(config(alone.path()), &edge)
        .await
        .expect("a lone validator does not read the record");
    host.stop().await.expect("stop");

    let directory = tempfile::tempdir().unwrap();
    unreadable(directory.path());
    let mut backup = config(directory.path());
    let deployment = backup
        .deployment
        .deal("127.0.0.1:0".parse().expect("address"))
        .expect("deployment");
    backup.device = HostDevice::Backup {
        record: deployment.record().to_vec(),
        active: "127.0.0.1:9".parse().expect("address"),
        switching: None,
    };
    let refused = HostedNode::start(backup, &edge)
        .await
        .expect_err("a backup that cannot read its record");
    let Error::Host(refused) = refused else {
        panic!("expected a host error, got {refused}");
    };
    assert!(
        matches!(refused, HostError::ActiveRecordUnreadable(_)),
        "{refused}"
    );
    assert!(
        !refused.node_runs(),
        "a failed start leaves no node running"
    );
}
