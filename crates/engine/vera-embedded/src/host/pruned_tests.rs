//! A device request on a node whose history retention pruned its first block.

use std::num::NonZeroU64;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::json;
use vera_jsonrpc::{LocalRpc, LocalRpcError};
use vera_node::{DeviceKey, SoloDeployment};

use super::{Deployment, DeviceChange, HostConfig, HostDevice, HostedNode};
use crate::SignedAdministrativeRequest;

/// Short enough for the retained history to pass block 1 within minutes at
/// the daemon's cadence.
const BLOCKS_PER_EPOCH: u64 = 32;

/// The code Vera answers a read below its retained history with.
const PRUNED: i32 = 4444;

/// The account key, `0279be…1798`, at threshold one.
fn account() -> vera_client::Secp256k1SigningKey {
    let mut secret = [0u8; 32];
    secret[31] = 1;
    vera_client::Secp256k1SigningKey::from_bytes((&secret).into()).expect("account key")
}

/// An active device whose deployment has epochs of [`BLOCKS_PER_EPOCH`].
fn config(directory: &std::path::Path) -> HostConfig {
    let deployment = Deployment {
        sealed_bulletin: false,
        chain_id: 9407,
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
    };
    let listen = "127.0.0.1:0".parse().expect("address");
    let dealt = deployment.deal(listen).expect("deployment");
    let mut record: serde_json::Value = serde_json::from_slice(dealt.record()).expect("record");
    record["blocks_per_epoch"] = json!(BLOCKS_PER_EPOCH);
    let short = SoloDeployment::new(
        serde_json::to_vec_pretty(&record).expect("record"),
        dealt.keys().clone(),
    );
    HostConfig {
        transport: Default::default(),
        data_dir: directory.to_path_buf(),
        deployment,
        device: HostDevice::Active {
            deployment: Box::new(short),
            switching: None,
        },
        listen,
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(10),
    }
}

/// Vera's answer for block 1, verified under `host`'s consensus key: its
/// parent, or the code it refused the block with.
async fn first_block(host: &HostedNode, rpc: &LocalRpc) -> Result<[u8; 32], Option<i32>> {
    match rpc
        .request::<vera_domain::LightBlock>("vera_getLightBlock", vec![json!("0x1")])
        .await
    {
        Ok(light) => vera_domain::verify_finalized_block(&light, &host.trusted)
            .map(|block| block.parent.0 .0)
            .map_err(|_| None),
        Err(LocalRpcError::Call { code, .. }) => Err(Some(code)),
        Err(_) => Err(None),
    }
}

/// The deployment's genesis block is known to a node whose first block is
/// pruned: the device request names it, and the account key's change applies.
///
/// Vera retains at least 1,024 cached revisions, a rewind of 1,024 and two
/// epochs, so the node finalizes more than 2,112 blocks before it prunes
/// block 1: minutes, whatever the epoch. The nightly run of the Vera feature
/// tests runs it (`.github/workflows/ci.yml`).
#[nuclei::test]
#[ignore = "Runs a node past its retained history for minutes; nightly Vera feature tests"]
#[mantra_macros::req_test("defra.acp.vera_embedded_device_terms")]
async fn a_device_request_names_the_genesis_after_block_one_is_pruned() {
    let directory = tempfile::tempdir().unwrap();
    let edge = edge::testing::edge();
    let retained =
        vera_node::minimum_history_retention(NonZeroU64::new(BLOCKS_PER_EPOCH).expect("epoch"));
    let host = HostedNode::start_tuned(config(directory.path()), &edge, |settings| {
        // The daemon's cadence crosses the retained window in minutes.
        settings.pacing = None;
        settings.history_retention = Some(retained);
    })
    .await
    .expect("hosted node");
    let rpc = host.rpc().await.expect("rpc");

    let deadline = Instant::now() + Duration::from_secs(60);
    let parent = loop {
        if let Ok(parent) = first_block(&host, &rpc).await {
            break parent;
        }
        assert!(Instant::now() < deadline, "block 1 is finalized");
        edge.sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(host.genesis_id(), parent);

    let deadline = Instant::now() + Duration::from_secs(1_200);
    while first_block(&host, &rpc).await != Err(Some(PRUNED)) {
        assert!(Instant::now() < deadline, "history retention deadline");
        edge.sleep(Duration::from_millis(500)).await;
    }

    let key = DeviceKey::generate().expect("transport key").public_key();
    let request = host
        .device_request(DeviceChange::Add(key.clone()), now() + 300)
        .await
        .expect("a device request after block 1 is pruned");
    assert_eq!(request.genesis_id, parent);
    let approval = vera_client::administration::approve_administration(&request, 0, &account())
        .expect("approval");
    host.administer(&SignedAdministrativeRequest {
        request,
        approvals: vec![approval],
    })
    .await
    .expect("applied");
    let listed = <[u8; 32]>::try_from(key.as_ref()).expect("transport key");
    assert!(host
        .devices()
        .await
        .expect("device list")
        .listed()
        .any(|device| device == listed));
    host.stop().await.expect("stop");
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock after 1970")
        .as_secs()
}
