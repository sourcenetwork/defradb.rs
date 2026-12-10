use std::net::TcpListener;
use std::time::{Duration, Instant};

use defra_harness::TestCluster;

/// How long the other process keeps the port before handing it back.
///
/// Long enough that the replacement node spawned meanwhile cannot bind
/// (startup is tens of milliseconds at best), short enough that the harness's
/// reclaim budget outlives it.
const HOLD: Duration = Duration::from_secs(3);

fn api_port(api_url: &str) -> u16 {
    api_url
        .rsplit(':')
        .next()
        .and_then(|p| p.parse().ok())
        .unwrap_or_else(|| panic!("no port in api url {}", api_url))
}

/// A restart must come back on the address its callers and peers already hold,
/// even when another process holds that port while the replacement starts.
///
/// The port is taken after `stop_node`'s reservation is let go and before the
/// replacement is spawned, so the replacement's first bind always fails. The
/// port-conflict retry waits for the holder to let go and tries the same ports
/// again: a restart may not move to fresh ones.
#[tokio::test]
async fn restart_keeps_its_ports_against_a_process_holding_one() {
    let mut cluster = TestCluster::builder()
        .rust_nodes(1)
        .build()
        .await
        .expect("failed to build cluster");
    let api_url = cluster.api_url(0).to_string();

    let mut stopped = cluster.stop_node(0).await.expect("node must stop");
    stopped.release_ports();
    let holder = TcpListener::bind(("127.0.0.1", api_port(&api_url)))
        .expect("the released port must be free to take");
    let handed_back = std::thread::spawn(move || {
        std::thread::sleep(HOLD);
        drop(holder);
        Instant::now()
    });

    let restarted = cluster
        .start_stopped_node(stopped, Duration::from_secs(60))
        .await;
    let restarted_at = Instant::now();
    let released_at = handed_back.join().expect("holder thread panicked");

    restarted.expect("node must restart once the other process lets go of its port");
    assert!(
        restarted_at >= released_at,
        "the replacement started while another process held its port"
    );
    assert_eq!(
        cluster.api_url(0),
        api_url,
        "restart must not move the node off the address its callers hold"
    );
}

/// Rust nodes started with P2P on run pinc: each logs its endpoint's start,
/// reports a `<peer id>@<udp address>` address, and one connects to the other
/// by it.
#[tokio::test]
async fn rust_nodes_with_p2p_start_on_pinc_and_connect() {
    let cluster = TestCluster::builder()
        .rust_nodes(2)
        .with_p2p()
        .build()
        .await
        .expect("failed to build cluster");
    for node in 0..2 {
        cluster
            .wait_for_log(node, "p2p_listening", Duration::from_secs(30))
            .await
            .expect("the pinc endpoint must start");
    }

    let address = defra_harness::extract_p2p_addr(&cluster, 1);
    let (peer_id, udp) = address
        .split_once('@')
        .unwrap_or_else(|| panic!("{address} is not a pinc address"));
    assert_eq!(defra_harness::extract_peer_id(&cluster, 1), peer_id);
    assert!(udp.starts_with("127.0.0.1:"), "{address}");

    cluster
        .client(0)
        .p2p_connect(&[&address])
        .expect("node 0 must reach node 1 at its pinc address");
}
