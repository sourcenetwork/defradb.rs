//! A stop its caller drops before it returns, a stop that begins under a
//! change of the devices, the settings a configuration gives the node, and
//! a start beside a record of the active device's address it cannot read.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use vera_node::{Device, DeviceKey, Switching};

use crate::Error;

use super::{device, release, Deployment, HostConfig, HostDevice, HostError, HostedNode};

pub(in crate::host) fn config(directory: &Path) -> HostConfig {
    HostConfig {
        transport: Default::default(),
        data_dir: directory.to_path_buf(),
        deployment: Deployment {
            blocks_per_epoch: None,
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
        listen: edge::testing::reserved_loopback(),
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(10),
    }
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
/// later; a lone validator starts without switching, as a node with no
/// peers. A device that took the deployment over opens it from its record,
/// as a validator.
#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_devices")]
async fn the_announced_address_and_the_devices_reach_the_node() {
    let created = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(created.path()), &edge)
        .await
        .expect("hosted node");
    let record = host.record().to_vec();
    host.stop().await.expect("stop");

    let directory = tempfile::tempdir().unwrap();
    let mut config = config(directory.path());
    config.dialable = Some("192.0.2.7:7400".parse().expect("address"));
    let alone = device::settings(&config).expect("settings");
    assert_eq!(alone.p2p_dialable, config.dialable);
    assert!(alone.switching.is_none(), "a lone device does not switch");

    let key = DeviceKey::generate().expect("transport key");
    config.device = HostDevice::Active {
        record: None,
        switching: Some(Switching::new(key.clone(), Vec::new())),
    };
    let active = device::settings(&config).expect("settings");
    assert_eq!(active.p2p_dialable, config.dialable);
    let switching = active.switching.expect("a shared device switches");
    assert!(switching.devices.is_empty());
    assert_eq!(switching.device_key.public_key(), key.public_key());

    config.device = HostDevice::Active {
        record: Some(record.clone()),
        switching: Some(Switching::new(key.clone(), Vec::new())),
    };
    let took_over = device::settings(&config).expect("settings");
    assert!(
        matches!(took_over.role, vera_node::DeviceRole::Active),
        "a device that took over validates"
    );
    assert_eq!(took_over.genesis.chain_id, 9406);

    let other = Device {
        key: DeviceKey::generate().expect("transport key").public_key(),
        address: "192.0.2.8:7400".parse().expect("address"),
    };
    config.device = HostDevice::Backup {
        record,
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
    let record = host.record().to_vec();
    host.stop().await.expect("stop");

    let directory = tempfile::tempdir().unwrap();
    unreadable(directory.path());
    let mut backup = config(directory.path());
    backup.device = HostDevice::Backup {
        record,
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

#[test]
fn startup_trust_failure_reports_a_stopped_node() {
    let receipt_error = HostError::Trust("invalid home committee".into());
    assert!(receipt_error.node_runs());
    assert!(!HostError::StartTrust(Box::new(receipt_error)).node_runs());
}

/// A hybrid term authorization without a signed route, which a follow
/// through the shared endpoint refuses before it reaches the term.
async fn unrouted_hybrid_follow(host: &HostedNode) -> vera_node::HybridTermAuthorization {
    let rpc = host.rpc().await.expect("node rpc");
    // Evidence is served only at the newest finalized block, so each
    // finalized header is tried as the cut until one is still the newest.
    let mut headers = rpc
        .subscribe("vera_subscribeHeaders", Vec::new(), 8)
        .await
        .expect("finalized header subscription");
    let (change, evidence) = loop {
        let header = headers
            .next::<vera_domain::GossipHeader>()
            .await
            .expect("finalized header stream ended")
            .expect("finalized header");
        if header.height == 0 {
            continue;
        }
        let change = vera_domain::TermChange {
            genesis_id: host.genesis_id().into(),
            term: header.term + 1,
            holder: [7; 32].into(),
            cut: vera_domain::TermCut {
                height: header.height,
                block: header.block_hash,
            },
        };
        let asked: Result<vera_client::HybridTermEvidence, _> = host
            .ask(
                &rpc,
                "vera_getHybridTermEvidence",
                vec![
                    serde_json::json!(change.cut),
                    serde_json::json!([change.holder]),
                ],
            )
            .await;
        match asked {
            Ok(evidence) => break (change, evidence),
            Err(error)
                if error
                    .to_string()
                    .contains("not the current finalized revision") => {}
            Err(error) => panic!("cut evidence: {error}"),
        }
    };
    vera_node::HybridTermAuthorization {
        certificate: vera_domain::HybridTermCertificate {
            change,
            devices: Vec::new(),
        },
        evidence,
        rpc: None,
    }
}

const UNROUTED: &str = "hybrid follower requires a signed RPC endpoint";

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_hybrid_route")]
async fn a_hybrid_follow_without_a_signed_route_is_refused_only_for_its_term() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(directory.path()), &edge)
        .await
        .expect("hosted node");
    assert!(host.hybrid_rpc().is_none());
    let authorization = unrouted_hybrid_follow(&host).await;

    let Err(Error::Host(direct)) = host.follow(authorization.clone()).await else {
        panic!("a follow without a device approval is refused");
    };
    assert!(direct.node_runs(), "{direct}");
    assert!(!direct.to_string().contains(UNROUTED), "{direct}");

    let endpoint =
        vera_client::HybridRpcEndpoint::new("http://127.0.0.1:1/", host.genesis_id().into())
            .expect("endpoint");
    let host = host.with_hybrid_rpc(endpoint);
    assert_eq!(
        host.hybrid_rpc().expect("shared endpoint").url().as_str(),
        "http://127.0.0.1:1/"
    );
    let Err(Error::Host(routed)) = host.follow(authorization).await else {
        panic!("a routed follow without a device approval is refused");
    };
    assert!(routed.node_runs(), "{routed}");
    assert!(!routed.to_string().contains(UNROUTED), "{routed}");
    assert_eq!(routed.to_string(), direct.to_string());
    host.stop().await.expect("stop");
}

#[test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
fn genesis_uses_default_or_configured_blocks_per_epoch() {
    let directory = tempfile::tempdir().unwrap();
    let default_cfg = config(directory.path());
    let default_genesis = super::genesis(default_cfg.deployment.clone()).expect("default genesis");
    assert_eq!(
        default_genesis.blocks_per_epoch,
        vera_node::SOLO_BLOCKS_PER_EPOCH
    );

    let mut short_deployment = default_cfg.deployment;
    short_deployment.blocks_per_epoch = Some(32);
    let short_genesis = super::genesis(short_deployment).expect("short genesis");
    assert_eq!(short_genesis.blocks_per_epoch, 32);
}

#[nuclei::test]
#[mantra_macros::req_test("defra.acp.vera_embedded_switching")]
async fn offline_recovery_config_sets_backup_offline_and_preserves_active_proof_rpc() {
    let created = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let host = HostedNode::start(config(created.path()), &edge)
        .await
        .expect("hosted node");
    let record = host.record().to_vec();
    host.stop().await.expect("stop");

    let key = DeviceKey::generate().expect("transport key");
    let directory = tempfile::tempdir().unwrap();
    let mut backup_cfg = config(directory.path());
    backup_cfg.transport.proof_rpc = Some("http://127.0.0.1:1/".to_owned());
    backup_cfg.device = HostDevice::Backup {
        record: record.clone(),
        active: "192.0.2.8:7400".parse().expect("address"),
        switching: Some(Switching::new(key.clone(), Vec::new())),
    };
    let mut backup = device::settings(&backup_cfg).expect("backup settings");
    assert!(!backup.backup_mut().expect("backup role").offline);
    super::configure_offline_recovery(&mut backup);
    assert!(backup.backup_mut().expect("backup role").offline);
    assert!(backup.transport.proof_rpc.is_none());
    // Rebuilding from HostConfig for a subsequent online start clears offline and restores proof_rpc.
    let mut online_again = device::settings(&backup_cfg).expect("online settings");
    assert!(!online_again.backup_mut().expect("backup role").offline);
    assert_eq!(
        online_again.transport.proof_rpc.as_deref(),
        Some("http://127.0.0.1:1/")
    );

    let mut active_cfg = config(directory.path());
    active_cfg.transport.proof_rpc = Some("http://127.0.0.1:1/".to_owned());
    active_cfg.device = HostDevice::Active {
        record: Some(record),
        switching: Some(Switching::new(key, Vec::new())),
    };
    let mut active = device::settings(&active_cfg).expect("active settings");
    super::configure_offline_recovery(&mut active);
    assert!(active.backup_mut().is_none());
    assert_eq!(
        active.transport.proof_rpc.as_deref(),
        Some("http://127.0.0.1:1/")
    );
}

#[path = "restart_tests.rs"]
pub(in crate::host) mod restart;
