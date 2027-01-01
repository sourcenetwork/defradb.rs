//! Regression tests for the Node::shutdown API (#813).
//!
//! Verifies:
//! 1. `shutdown()` can be called and returns
//! 2. After `shutdown()`, `is_shutdown()` reports true
//! 3. `shutdown()` is idempotent — repeated calls are safe no-ops
//! 4. After `shutdown()`, the database reports `is_closed() == true`
//! 5. Concurrent `shutdown()` callers block until teardown completes

use crate::outcome;

use defra_node::NodeBuilder;
#[cfg(feature = "p2p")]
use defra_node::PincConfig;
#[cfg(feature = "p2p")]
use defra_node::{NodeConfig, TransportConfig};
use outcome::Result;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn shutdown_reports_closed_database() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let node = NodeBuilder::default().build().await?;
            assert!(!node.is_shutdown(), "fresh node should not report shutdown");
            assert!(
                !node.database().is_closed(),
                "fresh database should not report closed"
            );

            node.shutdown().await.unwrap();

            assert!(
                node.is_shutdown(),
                "after shutdown(), is_shutdown() should return true"
            );
            assert!(
                node.database().is_closed(),
                "after shutdown(), database should report closed"
            );

            Ok(())
        })
        .unwrap()
}

#[test]
fn shutdown_is_idempotent() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let node = NodeBuilder::default().build().await?;

            // First call does real work.
            node.shutdown().await.unwrap();
            assert!(node.is_shutdown());
            assert!(node.database().is_closed());

            // Second and third calls must be safe no-ops.
            node.shutdown().await.unwrap();
            node.shutdown().await.unwrap();
            assert!(node.is_shutdown());
            assert!(node.database().is_closed());

            Ok(())
        })
        .unwrap()
}

#[test]
fn shutdown_concurrent_calls_are_safe() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let node = Arc::new(NodeBuilder::default().build().await?);

            // Fire several concurrent shutdown() calls. They should all return
            // without panicking, and the node should end up fully shut down.
            let handles: Vec<_> = (0..8)
                .map(|_| {
                    let n = node.clone();
                    edge::testing::edge().spawn(async move { n.shutdown().await })
                })
                .collect();

            for h in handles {
                h.await.expect("shutdown task should not panic").unwrap();
            }

            assert!(node.is_shutdown());
            assert!(node.database().is_closed());

            Ok(())
        })
        .unwrap()
}

#[cfg(feature = "p2p")]
#[test]
fn pinc_shutdown_releases_persistent_store() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir()?;
            let path = dir.path().join("data.regolith");
            let config = NodeConfig {
                edge: Some(edge::testing::edge()),
                transport: TransportConfig::Pinc(PincConfig {
                    bind: std::net::SocketAddr::new(
                        std::net::IpAddr::from(std::net::Ipv4Addr::LOCALHOST),
                        0,
                    ),
                    peer_key: defra_node::PeerKeySource::Store,
                    ..Default::default()
                }),
                ..Default::default()
            };
            let node = NodeBuilder::default()
                .with_config(config)
                .data_path(&path)
                .build()
                .await?;

            node.shutdown().await.unwrap();
            drop(node);

            let reopened = storage::RegolithStore::open(&path)?;
            storage::Store::close(&reopened).await?;

            Ok(())
        })
        .unwrap()
}

#[test]
fn concurrent_shutdown_callers_wait_for_teardown_completion() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let node = Arc::new(NodeBuilder::default().build().await?);

            let callers: Vec<_> = (0..4)
                .map(|_| {
                    let node = node.clone();
                    edge::testing::edge().spawn(async move {
                        node.shutdown().await.unwrap();
                        assert!(
                            node.database().is_closed(),
                            "shutdown() returned before the database closed"
                        );
                    })
                })
                .collect();

            edge::testing::edge()
                .timeout(Duration::from_secs(5), async {
                    for caller in callers {
                        caller.await.expect("a shutdown task should not panic");
                    }
                })
                .await
                .expect("shutdown tasks did not finish");

            Ok(())
        })
        .unwrap()
}

/// A node whose teardown fails reports that failure to every `shutdown` caller, not just the
/// first (#4109).
#[test]
fn a_teardown_failure_reaches_a_concurrent_and_a_later_shutdown_caller() -> Result<()> {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir()?;
            let fault = Arc::new(storage::testing::FaultEnv::default());
            let mut options = storage::RegolithStoreOptions::default();
            options.engine = options.engine.env(fault.clone());
            let node = Arc::new(
                NodeBuilder::default()
                    .data_path(dir.path())
                    .with_regolith_options(options)
                    .build()
                    .await?,
            );
            fault.arm(storage::testing::Fault::Io);

            let callers: Vec<_> = (0..2)
                .map(|_| {
                    let node = Arc::clone(&node);
                    edge::testing::edge().spawn(async move { node.shutdown().await })
                })
                .collect();
            let mut failures = Vec::new();
            for caller in callers {
                let result = caller.await.expect("shutdown task should not panic");
                failures.push(
                    result
                        .expect_err("a failed teardown must fail every shutdown caller")
                        .to_string(),
                );
            }
            let later = node
                .shutdown()
                .await
                .expect_err("a later shutdown caller must see the teardown failure")
                .to_string();
            failures.push(later);
            assert!(
                !failures[0].is_empty(),
                "the teardown failure has no message"
            );
            assert!(
                failures.iter().all(|failure| failure == &failures[0]),
                "shutdown callers saw different failures: {failures:?}"
            );
            fault.disarm();
            Ok(())
        })
        .unwrap()
}
