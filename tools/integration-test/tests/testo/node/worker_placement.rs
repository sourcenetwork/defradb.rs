//! Test nodes run many to a host, and each process's CPU ledger knows only
//! itself, so the harness runs them unpinned. The nodes here that keep the
//! product's default show that it still pins on Linux. Off Linux that default
//! is already unpinned, so what a running node reports guards the harness's
//! change only in the Linux run.

use integration_test::actions::stream::StreamNodeSpec;
use integration_test::actions::{Actions, AddCollection, Request};
use integration_test::crash::NodeProcess;
use integration_test::launcher::ProcessSpec;
use integration_test::nodes::{NodeSpec, ProcessBinary, ProcessStart, TestNode};
use integration_test::test_case::State;
use integration_test::ClientType;
use serde_json::json;
use testo::action::ActionInstance;
use testo::prelude::Multiplier;

/// What the in-process `node` reports of its workers.
fn embedded_report(node: &TestNode) -> String {
    node.embedded()
        .expect("an in-process node")
        .database()
        .pool()
        .expect("the node's worker pool")
        .report()
        .to_string()
}

/// Whether `report` is of workers asked to run unpinned. A pool on the
/// product's default that finds every CPU held by other pools of its process
/// falls back to one unpinned worker, which reads the same but for its note.
fn asked_unpinned(report: &str) -> bool {
    report.contains("unpinned: unpinned on ") && !report.contains("free of other pools")
}

/// Whether `report` is of workers all pinned: a partly pinned pool also counts
/// the workers left "unpinned on".
fn all_pinned(report: &str) -> bool {
    report.contains("pinned: pinned on ") && !report.contains("unpinned on ")
}

/// Start a node, in this process or as `defradb start` in one of its own,
/// create a document, query it, and answer what the node reports of its
/// workers.
fn worker_report(launched: bool, product_placement: bool) -> String {
    let (client, process) = match launched {
        true => (ClientType::RustHttp, Some(ProcessBinary::Rust)),
        false => (ClientType::InProcess, None),
    };
    let mut spec = NodeSpec::default();
    spec.process = process;
    spec.process_start = ProcessStart {
        default_store: Some("memory".to_owned()),
        no_p2p: true,
        ..Default::default()
    };
    spec.without_hub = true;
    spec.product_placement = product_placement;
    // No `Connect`: under nextest the node asked for here is the only one in
    // this process, so a pinned one finds every CPU free.
    let mut state = State::default();
    state.client_type = Some(client);
    state.try_start_node("db", spec).expect("start the node");
    let create_and_query: [ActionInstance<Actions>; 3] = [
        AddCollection {
            sdl: "type User { name: String }".into(),
            ..Default::default()
        }
        .into(),
        Request {
            request: r#"mutation { add_User(input: {name: "Ann"}) { name } }"#.into(),
            expected_data: json!({"add_User": [{"name": "Ann"}]}),
            ..Default::default()
        }
        .into(),
        Request {
            request: "{ User { name } }".into(),
            expected_data: json!({"User": [{"name": "Ann"}]}),
            ..Default::default()
        }
        .into(),
    ];
    // A launched node is reached over HTTP, so each action takes the client's
    // form. The `Connect` that `apply` puts first would replace the node.
    let state = testo::action::execute(state, &client.apply(&create_and_query)[1..]);
    let node = state.node("db").expect("a running node");
    match launched {
        // The pool logs what it was granted on one line, and each of its notes
        // on a line of its own.
        true => node
            .started()
            .expect("a process node")
            .boot_log()
            .lines()
            .filter(|line| {
                line.contains("worker pool started") || line.contains("worker placement")
            })
            .collect::<Vec<_>>()
            .join("\n"),
        false => embedded_report(&node),
    }
}

#[test]
fn harness_nodes_run_their_workers_unpinned() {
    for launched in [false, true] {
        let report = worker_report(launched, false);
        assert!(asked_unpinned(&report), "launched {launched}: {report}");
    }
}

/// [`asked_unpinned`] knows a fallback by the words of its note, so it is given
/// a real one.
#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "macOS pins nothing, so no pool there holds a CPU to fall back from"
)]
fn a_fallback_to_unpinned_workers_is_not_asked_unpinned() {
    // A worker on each allowed CPU holds them all, whatever the core kinds or a
    // CPU quota would have `Workers::Auto` leave free.
    let every_cpu = workers::topology::Topology::detect().cpu_count();
    let first = workers::Pool::start(workers::Config {
        workers: workers::Workers::Count(every_cpu),
        ..Default::default()
    })
    .expect("start the first pool");
    let second = workers::Pool::start(workers::Config::default()).expect("start the second pool");
    let pinned = first.report().to_string();
    let notes = second.report().notes.len();
    let fallback = second.report().to_string();
    second.shutdown_blocking().expect("stop the second pool");
    first.shutdown_blocking().expect("stop the first pool");

    assert!(all_pinned(&pinned), "{pinned}");
    assert!(
        notes > 0 && fallback.contains("unpinned: unpinned on "),
        "{fallback}"
    );
    assert!(!asked_unpinned(&fallback), "{fallback}");
}

/// A stream node is built apart from the other nodes.
#[test]
fn a_stream_node_runs_its_workers_unpinned() {
    let mut spec = NodeSpec::default();
    spec.stream = Some(StreamNodeSpec::default());
    let mut state = State::default();
    state
        .start_stream_node("db", spec)
        .expect("start the stream node");
    let report = embedded_report(&state.node("db").expect("a running node"));
    assert!(asked_unpinned(&report), "{report}");
}

#[test]
fn a_crash_host_node_runs_its_workers_unpinned() {
    let dir = tempfile::tempdir().expect("a data directory");
    let node = NodeProcess::start(dir.path()).expect("start the node's process");
    let report = node.workers().expect("the node says where its workers are");
    node.stop().expect("stop the node");
    assert!(asked_unpinned(&report), "{report}");
}

#[test]
fn a_process_spec_starts_its_node_unpinned() {
    let args = ProcessSpec::defradb("defradb", "rootdir").args;
    let named = args
        .iter()
        .filter(|arg| arg.starts_with("--worker-placement"))
        .count();
    assert_eq!(named, 1, "{args:?}");
    assert!(
        args.windows(2)
            .any(|pair| pair == ["--worker-placement", "unpinned"]),
        "{args:?}"
    );
}

#[test]
fn unpin_workers_names_a_placement_the_cli_reads_as_unpinned() {
    let mut config = cli::config::Config::default();
    integration_test::unpin_workers(&mut config);
    assert_eq!(config.workers.placement.as_deref(), Some("unpinned"));
    let pool = config.workers.pool_config().expect("a readable setting");
    assert_eq!(pool.placement, workers::Placement::Unpinned);
}

/// macOS pins nothing, so its default is unpinned.
#[test]
fn a_node_given_no_placement_keeps_the_product_default() {
    for launched in [false, true] {
        let report = worker_report(launched, true);
        let kept = match cfg!(target_os = "linux") {
            true => all_pinned(&report),
            false => asked_unpinned(&report),
        };
        assert!(kept, "launched {launched}: {report}");
    }
}
