//! A block sync waits for a provider's blocks as long as
//! `PincEndpointConfig::block_sync_timeout` says, not a fixed 30 s.

use std::time::{Duration, Instant};

use cid::Cid;
use multihash_codetable::{Code, MultihashDigest};

use super::{connect, loopback, run, TestNode};
use crate::PincEndpointConfig;
use p2p::transport::{FetchFailureCause, P2PTransport, TransportEvent};

#[test]
fn a_block_sync_a_provider_never_answers_times_out_at_the_configured_timeout() {
    run(async {
        let mut config = PincEndpointConfig::new(super::seeds(), loopback());
        config.max_connections = 8;
        config.block_sync_timeout = Duration::from_millis(300);
        let mut requester = TestNode::with_config(config).await;
        // Nothing answers the CAR requests this node's events carry.
        let provider = TestNode::spawn().await;
        connect(&requester.transport, &provider.transport).await;
        let root = Cid::new_v1(0x71, Code::Sha2_256.digest(b"a block nobody serves"));
        let started = Instant::now();
        let query = requester
            .transport
            .sync_blocks(root, vec![provider.id.clone()], Vec::new())
            .await
            .unwrap();
        let cause = requester
            .next(|event| match event {
                TransportEvent::BlockSyncComplete {
                    query_id,
                    success: false,
                    cause,
                    ..
                } if query_id == query => Some(cause),
                _ => None,
            })
            .await;
        assert_eq!(cause, Some(FetchFailureCause::TimedOut));
        // Well under the 30 s default, and no sooner than the timeout.
        let waited = started.elapsed();
        assert!(waited >= Duration::from_millis(300), "{waited:?}");
        assert!(waited < Duration::from_secs(5), "{waited:?}");
        requester.shutdown().await;
        provider.shutdown().await;
    });
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn handoff_waits_until_the_last_provider_finishes_setup() {
    use crate::requests::BlockHandoff;
    use std::rc::Rc;

    let (reply, mut caller) = p2p::rt::oneshot::channel();
    let id = p2p::QueryId(7);
    let first = Rc::new(BlockHandoff::new(id, reply));
    let second = Rc::clone(&first);
    drop(first);
    assert_eq!(
        caller.try_recv().unwrap_err(),
        p2p::rt::oneshot::error::TryRecvError::Empty
    );
    drop(second);
    assert_eq!(caller.try_recv().unwrap().unwrap(), id);
}

#[test]
#[mantra_macros::req_test("defra.cli.pinc.block_sync_timeout")]
fn shutdown_rejects_an_unfinished_handoff_only_once() {
    run(async {
        let (reply, mut caller) = p2p::rt::oneshot::channel();
        let setup = std::rc::Rc::new(crate::requests::BlockHandoff::new(p2p::QueryId(7), reply));
        let mut tasks = nuclei::task::JoinSet::new();
        let handle = tasks.spawn_local(std::future::pending::<()>());
        let sync = crate::endpoint::BlockSync::new(handle, &setup);
        sync.abort();
        drop(setup);
        let error = caller.try_recv().unwrap().unwrap_err();
        assert!(error.to_string().contains("stopped during setup"));
    });
}
