//! The C link API: a host's callbacks, and the `defra_link_*` calls it
//! reports what its radio does with.

use std::ffi::c_int;

use super::link::*;
use crate::test_support::{close, local_options, node_with};
use crate::types::NodeInitOptions;

/// Every `defra_link_*` call answers as for a node without links, on a node
/// started without a link host and on a handle that names no node.
#[test]
fn a_node_without_links_answers_every_link_call_as_unknown() {
    let node = node_with(local_options());
    let peer = crate::test_support::cstr(&"ab".repeat(32));
    for handle in [node, 0, usize::MAX] {
        unsafe { defra_link_discovered(handle, 1, peer.as_ptr()) };
        defra_link_lost(handle, 1);
        assert_eq!(defra_link_open_succeeded(handle, 1, 1), 0);
        assert_eq!(defra_link_accepted(handle, 1, 1), 0);
        defra_link_open_failed(handle, 1);
        let bytes = [1u8, 2, 3];
        assert_eq!(
            unsafe { defra_link_received(handle, 1, bytes.as_ptr(), bytes.len()) },
            DEFRA_LINK_RECEIVED_UNKNOWN
        );
        defra_link_closed(handle, 1);
    }
    close(node);
}

/// The error `options` fail `defra_node_new` with.
fn refused(options: NodeInitOptions) -> String {
    let mut result = unsafe { crate::node::defra_node_new(options) };
    assert_ne!(result.status, 0, "the node started");
    let error = crate::test_support::text(result.error);
    unsafe { crate::types::defra_new_node_result_free(&mut result) };
    error
}

extern "C" fn ignore_open(_context: usize, _request: u64, _device: u64) {}

extern "C" fn drop_send(_context: usize, _link: u64, _bytes: *const u8, _len: usize) -> c_int {
    0
}

extern "C" fn ignore_link(_context: usize, _link: u64) {}

#[cfg(not(feature = "p2p"))]
#[test]
fn a_build_without_p2p_refuses_a_link_host() {
    let error = refused(NodeInitOptions {
        link_host_open: Some(ignore_open),
        link_host_send: Some(drop_send),
        link_host_close: Some(ignore_link),
        link_host_resume: Some(ignore_link),
        ..local_options()
    });
    assert!(error.contains("does not include P2P"), "{error}");
}

#[cfg(feature = "p2p")]
mod with_p2p {
    use std::collections::VecDeque;
    use std::ffi::c_int;
    use std::time::Duration;

    use regolith::sync::SegQueue;

    use super::*;
    use crate::p2p::{defra_mobile_peer_details, defra_p2p_info, defra_p2p_peer_list};
    use crate::test_support::{cstr, ok, ok_json, wait_for};

    fn p2p_options() -> NodeInitOptions {
        NodeInitOptions {
            disable_p2p: 0,
            ..local_options()
        }
    }

    #[test]
    fn a_link_host_sets_all_four_callbacks_or_none() {
        let error = refused(NodeInitOptions {
            link_host_open: Some(ignore_open),
            link_host_send: Some(drop_send),
            ..p2p_options()
        });
        assert!(error.contains("together"), "{error}");
    }

    #[test]
    fn a_link_host_needs_p2p() {
        let error = refused(NodeInitOptions {
            link_host_open: Some(ignore_open),
            link_host_send: Some(drop_send),
            link_host_close: Some(ignore_link),
            link_host_resume: Some(ignore_link),
            ..local_options()
        });
        assert!(
            error.contains("local links require a P2P transport"),
            "{error}"
        );
    }

    #[test]
    fn a_link_cap_past_sixteen_is_refused_at_start() {
        let error = refused(NodeInitOptions {
            link_host_open: Some(ignore_open),
            link_host_send: Some(drop_send),
            link_host_close: Some(ignore_link),
            link_host_resume: Some(ignore_link),
            max_links: 17,
            ..p2p_options()
        });
        assert!(
            error.contains("max_links must be 1 to 16, got 17"),
            "{error}"
        );
    }

    #[test]
    fn a_negative_link_cap_is_refused_with_its_own_value() {
        let error = refused(NodeInitOptions {
            link_host_open: Some(ignore_open),
            link_host_send: Some(drop_send),
            link_host_close: Some(ignore_link),
            link_host_resume: Some(ignore_link),
            max_links: -1,
            ..p2p_options()
        });
        assert!(
            error.contains("max_links must be 1 to 16, got -1"),
            "{error}"
        );
    }

    /// What the node asked of a test host, kept for the test's own loop to
    /// carry out: a host does nothing inside a callback.
    enum Call {
        Open { request: u64 },
        Send { link: u64, bytes: Vec<u8> },
        Close { link: u64 },
    }

    /// A test host: the calls the node made, under the context it passes.
    struct Host {
        calls: SegQueue<Call>,
    }

    fn host(context: usize) -> &'static Host {
        // SAFETY: every context a test passes is a leaked `Host`.
        unsafe { &*(context as *const Host) }
    }

    extern "C" fn host_open(context: usize, request: u64, _device: u64) {
        host(context).calls.push(Call::Open { request });
    }

    extern "C" fn host_send(context: usize, link: u64, bytes: *const u8, len: usize) -> c_int {
        // SAFETY: the node passes `len` readable bytes.
        let bytes = unsafe { std::slice::from_raw_parts(bytes, len) }.to_vec();
        host(context).calls.push(Call::Send { link, bytes });
        1
    }

    extern "C" fn host_close(context: usize, link: u64) {
        host(context).calls.push(Call::Close { link });
    }

    // Held sends are offered again on every pass, so a resume needs no call.
    extern "C" fn host_resume(_context: usize, _link: u64) {}

    /// One node, its host, and the channels between its links and the
    /// other node's: `(mine, theirs)`.
    struct Side {
        node: usize,
        host: &'static Host,
        pairs: Vec<(u64, u64)>,
        held: VecDeque<Call>,
        /// The last link handle this side's host gave out.
        handles: u64,
    }

    impl Side {
        fn start() -> Self {
            let host: &'static Host = Box::leak(Box::new(Host {
                calls: SegQueue::new(),
            }));
            let listen = cstr("127.0.0.1:0");
            let node = node_with(NodeInitOptions {
                listening_addresses: listen.as_ptr(),
                link_host_open: Some(host_open),
                link_host_send: Some(host_send),
                link_host_close: Some(host_close),
                link_host_resume: Some(host_resume),
                link_host_context: host as *const Host as usize,
                ..p2p_options()
            });
            Side {
                node,
                host,
                pairs: Vec::new(),
                held: VecDeque::new(),
                handles: 0,
            }
        }

        fn peer_id(&self) -> String {
            let addresses = ok_json(defra_p2p_info(self.node, 0));
            let first = addresses[0].as_str().expect("a P2P address").to_owned();
            first
                .split('@')
                .next()
                .expect("<peer id>@<address>")
                .to_owned()
        }

        /// A handle this side's host never gave before.
        fn handle(&mut self) -> u64 {
            self.handles += 1;
            self.handles
        }

        fn theirs(&self, mine: u64) -> Option<u64> {
            self.pairs
                .iter()
                .find(|(link, _)| *link == mine)
                .map(|(_, theirs)| *theirs)
        }
    }

    /// Carries out what each node asked of its host, as a radio joining the
    /// two would: opens a channel at both ends, moves bytes, closes.
    fn pump(sides: &mut [Side; 2]) {
        for me in 0..2 {
            let other = 1 - me;
            let mut calls: VecDeque<Call> = std::mem::take(&mut sides[me].held);
            while let Some(call) = sides[me].host.calls.pop() {
                calls.push_back(call);
            }
            while let Some(call) = calls.pop_front() {
                match call {
                    Call::Open { request } => {
                        // The channel can take bytes at both ends before
                        // either node hears of it.
                        let mine = sides[me].handle();
                        let theirs = sides[other].handle();
                        sides[me].pairs.push((mine, theirs));
                        sides[other].pairs.push((theirs, mine));
                        assert_eq!(defra_link_accepted(sides[other].node, 1, theirs), 1);
                        assert_eq!(defra_link_open_succeeded(sides[me].node, request, mine), 1);
                    }
                    Call::Send { link, bytes } => {
                        let Some(theirs) = sides[me].theirs(link) else {
                            continue;
                        };
                        let status = unsafe {
                            defra_link_received(
                                sides[other].node,
                                theirs,
                                bytes.as_ptr(),
                                bytes.len(),
                            )
                        };
                        if status == DEFRA_LINK_RECEIVED_FULL {
                            // Held, in order, until the node has room.
                            calls.push_front(Call::Send { link, bytes });
                            sides[me].held = calls;
                            break;
                        }
                    }
                    Call::Close { link } => {
                        if let Some(theirs) = sides[me].theirs(link) {
                            defra_link_closed(sides[me].node, link);
                            defra_link_closed(sides[other].node, theirs);
                        }
                    }
                }
            }
        }
    }

    /// Runs `pump` on a thread of its own until the answer it returns is
    /// dropped, as a radio moves bytes whatever the test is doing.
    struct Radio {
        stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
        thread: Option<std::thread::JoinHandle<[Side; 2]>>,
    }

    impl Radio {
        fn run(mut sides: [Side; 2]) -> Self {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stopping = stop.clone();
            let thread = std::thread::spawn(move || {
                while !stopping.load(std::sync::atomic::Ordering::Acquire) {
                    pump(&mut sides);
                    std::thread::sleep(Duration::from_millis(1));
                }
                sides
            });
            Radio {
                stop,
                thread: Some(thread),
            }
        }

        /// Stops the radio, and closes both nodes.
        fn close(mut self) {
            self.stop.store(true, std::sync::atomic::Ordering::Release);
            let sides = self
                .thread
                .take()
                .expect("running")
                .join()
                .expect("the radio panicked");
            for side in sides {
                close(side.node);
            }
        }
    }

    /// Two nodes that know nothing of each other's addresses find each
    /// other through their hosts' radio, prove who they are over a link,
    /// and connect over it, which their peer details name.
    #[test]
    fn two_nodes_a_host_joins_prove_each_other_and_connect_over_the_link() {
        let sides = [Side::start(), Side::start()];
        let ids = [sides[0].peer_id(), sides[1].peer_id()];
        let nodes = [sides[0].node, sides[1].node];
        let radio = Radio::run(sides);
        for me in 0..2 {
            let other = cstr(&ids[1 - me]);
            unsafe { defra_link_discovered(nodes[me], 1, other.as_ptr()) };
        }

        // Each side names the link as its path to the other.
        for me in 0..2 {
            let other = cstr(&ids[1 - me]);
            wait_for(Duration::from_secs(20), || {
                let details =
                    ok_json(unsafe { defra_mobile_peer_details(nodes[me], other.as_ptr(), 0) });
                match details["connection"]["path"] == "link" {
                    true => Ok(()),
                    false => Err(format!("node {me} has {details}")),
                }
            });
        }
        // The node that dialed lists the other as connected, with no
        // address: a link's address never leaves the node.
        wait_for(Duration::from_secs(20), || {
            let lists = [
                ok(defra_p2p_peer_list(nodes[0], 0)),
                ok(defra_p2p_peer_list(nodes[1], 0)),
            ];
            let listed = (0..2).any(|me| lists[me].contains(&ids[1 - me]));
            match listed && !lists.iter().any(|list| list.contains('@')) {
                true => Ok(()),
                false => Err(format!("the nodes list {lists:?}")),
            }
        });
        radio.close();
    }
}
