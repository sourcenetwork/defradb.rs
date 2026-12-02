//! A stop its caller drops before it returns.

use std::path::Path;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use super::{release, Deployment, HostConfig, HostDevice, HostedNode};

fn config(directory: &Path) -> HostConfig {
    HostConfig {
        data_dir: directory.to_path_buf(),
        deployment: Deployment {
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
        },
        device: HostDevice::Alone,
        listen: "127.0.0.1:0".parse().expect("address"),
        dialable: None,
        start_deadline: Duration::from_secs(60),
        stop_deadline: Duration::from_secs(10),
    }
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
