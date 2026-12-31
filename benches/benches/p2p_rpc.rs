//! One node's API called over plain HTTP, over P2P directly and over P2P
//! through a relay hub, by 1, 4, 16 and 64 concurrent callers.
//!
//! `cargo bench -p benches --bench p2p_rpc`
//!
//! The three paths call the same node: one store, the same documents, the
//! same identity (the owner of the node's access control) and the same
//! GraphQL text, so each call does the same work in the core and only the
//! road to it differs. The node has an identity but is built to write
//! unsigned blocks (`with_identity_only`): HTTP would otherwise sign what it
//! creates with the owner's key and a peer's write never carries the node's,
//! and the run reads back the stored blocks of a create over each path and
//! stops if one is signed. Three operations: a query of one document by ID, a
//! query of 256 documents of 4 KiB that answers about 1 MiB, and a create.
//! Callers share a count of calls: each takes the next when its last is done,
//! so all of them stay busy until the calls run out, and a cell's calls per
//! second are those finished by the time its last call started, over that
//! time. HTTP callers keep their connections alive (a warm-up opens them),
//! and P2P callers share the one pinc connection of their node and open a
//! stream per call. A result is decoded the same way on both sides: into the
//! core's `QueryResponse`.
//!
//! The server, the callers and the hub each run on a network runtime of their
//! own, as a real caller's would: 4, 4 and 2 threads. The direct caller's node
//! is on the IPv6 loopback beside the server and dials its address. The
//! relayed caller's node is on the IPv4 loopback and knows the server only by
//! its peer ID: the two share no address family, so no direct path between
//! them exists and every packet of that path goes through the hub. A host
//! without the IPv6 loopback, or whose IPv6 wildcard socket does not take
//! IPv4, stops the run with a sentence that says so. Both nodes' reports of
//! their connection's path are checked: the direct caller's must be `direct`
//! and a relayed caller's `relay`, before and after the run, and a relayed
//! caller's right after its first call and again after its cell.
//!
//! Because of a defect in pinc, a relayed connection ends after about 31 s in
//! which the member that opened it writes nothing to its hub, so each relay
//! cell runs on a node started just before it, its start and first dial are
//! not timed, and a relay cell that does not finish its calls within 28 s of
//! its node's start is reported as not clean. The hub also forwards to the
//! server only while the server writes to it, which it does not while it
//! answers queries; so each relay cell starts with one HTTP create on the
//! server (the only write of the run besides the creates, adding one document
//! and so one topic). No other path runs it. The relay is measured in the
//! first stage only: an earlier version of this benchmark could not start a
//! relayed caller once the server's topics were full, and that has not been
//! checked again. A large call through the relay takes about 90 ms and a
//! relay cell must end within 28 s, so the large calls are 160 a cell (and
//! never fewer than 4 for each caller).
//!
//! A node tracks a topic for each document, up to `PincConfig::max_topics`
//! (4096), and P2P calls cost more the more it tracks. The run has two stages
//! for that: the queries first with the server at about 260 topics (the 257
//! documents it starts with, a few the run's checks create, and one for each
//! relay cell), then, after HTTP creates fill the server's topics, the
//! queries again and the create. Tables say which.
//!
//! What it measures: the cost of the road to the node on one machine. What it
//! cannot say: anything about a network. It runs on loopback with no latency,
//! loss, reordering or NAT, so a relay hop costs one more trip through a local
//! socket and the hub's CPU, never the distance to a hub; the hub and the
//! relayed caller are one machine's processes, so nothing in it shows a hub
//! that is busy with other members; caller, server and hub share this
//! machine's cores, so a busy host moves every number, and the load is
//! printed before and after. Percentiles are per round; the table shows their
//! median across the clean rounds and the lowest and highest round. A round
//! that fails a call or does not finish is counted and described in its cell,
//! adds nothing to the numbers, and leaves the cell out of the dashboard
//! families, which are then marked contaminated; the run ends with an error if
//! any cell was not clean, after it printed everything.
//!
//! One peer may hold 32 calls on a node unless its operator sets another limit
//! (`net.p2p_rpc_max_calls_per_peer`, `PincConfig::rpc_limits`), so 64 callers
//! of one peer would be refused as busy. The server is given 128 for its P2P
//! callers: with exactly 64, one call of 4096 at 64 callers was still refused,
//! as a caller sees its answer before the node frees the slot. The limit does
//! not apply to HTTP, which keeps the server's own default (1000 concurrent
//! requests). The nodes also do not load their persisted collections; nothing
//! else differs from the defaults.
//!
//! Override with DEFRA_P2P_BENCH_ROUNDS (default 3), DEFRA_P2P_BENCH_CALLERS
//! (comma-separated, each above 0), DEFRA_P2P_BENCH_SMALL, DEFRA_P2P_BENCH_LARGE
//! and DEFRA_P2P_BENCH_CREATE (calls measured per cell, at least 4 for each
//! caller), DEFRA_P2P_BENCH_OPS (comma-separated from small, large, create) and
//! DEFRA_P2P_BENCH_PATHS (from http, direct, relay), DEFRA_P2P_BENCH_TOPICS
//! (from few, full) and DEFRA_BENCH_OUT (where the results go). One JSON line
//! per sample on stdout.

mod p2p_rpc_support;

use defra_perf::emit::Trust;
use defra_perf::measure::{self, CountingAllocator};

use std::time::Instant;

use p2p_rpc_support::{
    phase, uptime, Cells, Operation, Path, Phase, Rig, Settings, Topics, PHASE_LIMIT,
};

#[global_allocator]
static ALLOC: CountingAllocator<mimalloc::MiMalloc> = CountingAllocator(mimalloc::MiMalloc);

/// One cell of the table in one round.
struct Cell {
    topics: Topics,
    operation: Operation,
    count: usize,
    path: Path,
    round: usize,
}

/// A warm-up, then the calls: all callers at once, each calling one at a time.
fn measure_cell(rig: &mut Rig, settings: &Settings, cell: &Cell, cells: &mut Cells) {
    let Cell {
        topics,
        operation,
        count,
        path,
        round,
    } = *cell;
    if path == Path::Relay {
        rig.wake_server();
        rig.fresh_relay();
    }
    let caller = rig.road(path).clone();
    let calls = settings.target(operation, count);
    let warm = Settings::warm(calls, count);
    let relay_until = rig.relay_deadline();
    let until = move || match path {
        Path::Relay => relay_until,
        _ => Instant::now() + PHASE_LIMIT,
    };
    let tag = format!("{}-{}-{count}-{round}", path.name(), operation.name());
    let warm_tag = format!("w{tag}");
    let (edge, queries) = (&rig.caller_edge, &rig.queries);
    let run = async {
        let plan = Phase {
            operation,
            callers: count,
            calls: warm,
            tag: &warm_tag,
            deadline: until(),
        };
        phase(edge, &caller, queries, &plan).await;
        measure::reset();
        let plan = Phase {
            calls,
            tag: &tag,
            deadline: until(),
            ..plan
        };
        let sample = phase(edge, &caller, queries, &plan).await;
        (sample, measure::taken().count, Instant::now())
    };
    let (mut sample, allocations, ended) = edge.block_on(run).expect("a cell runs");
    // A phase stops starting calls at the deadline, not the call under way.
    if path == Path::Relay && ended > relay_until {
        sample.fail("the relayed cell ended after its node's 28 s".to_owned());
    }
    match (path, rig.path_of(path).as_deref()) {
        (Path::Direct, Some(seen)) => assert_eq!(seen, "direct", "the direct caller's path"),
        (Path::Relay, Some(seen)) if seen != "relay" => {
            sample.fail(format!("the relayed caller's path after the cell: {seen}"));
        }
        _ => {}
    }
    cells.record(
        round,
        (topics, operation, count, path),
        &sample,
        allocations,
    );
}

fn main() {
    // Quiet unless RUST_LOG asks: the hub logs its relay counters when it stops.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let settings = Settings::from_env();
    let guard = defra_perf::run_meta::load_guard(
        std::env::var_os("DEFRA_BASELINE_LOAD_GUARD")
            .as_deref()
            .map(std::path::Path::new),
    );
    let before = uptime();
    println!("uptime before: {before}");
    let mut rig = Rig::start();

    let mut cells = Cells::default();
    for stage in settings.stages() {
        if stage.topics == Topics::Full {
            println!("topics filled with {} documents", rig.fill_topics());
        }
        for round in 0..settings.rounds {
            for &operation in &stage.operations {
                for &count in &settings.callers {
                    for path in settings.order(round) {
                        if !stage.runs(path) {
                            continue;
                        }
                        let cell = Cell {
                            topics: stage.topics,
                            operation,
                            count,
                            path,
                            round,
                        };
                        measure_cell(&mut rig, &settings, &cell, &mut cells);
                    }
                }
            }
        }
    }

    let (direct, relay) = rig.paths();
    println!("paths after: direct={direct} relay={relay}");
    let after = uptime();
    println!("uptime after: {after}");

    cells.print(&settings);
    let trust = if guard.passed {
        Trust::Clean
    } else {
        Trust::Contaminated
    };
    cells.emit(
        &settings,
        trust,
        &format!("before: {before}; after: {after}"),
    );
    rig.stop();
    // The relayed node of the last cell may have ended by now; it must not
    // have found a direct path, and the direct node must still have its own.
    assert_eq!(direct, "direct", "the direct caller's path after the run");
    assert_ne!(relay, "direct", "the relayed caller found a direct path");
    assert_eq!(
        cells.unclean(),
        0,
        "cells had calls that failed or did not finish: see the tables above"
    );
}
