//! What every write costs a node that serves idle GraphQL subscription
//! streams (#3939).
//!
//! ```text
//! cargo bench -p benches --bench subscription_fanout
//! ```
//!
//! A Gents client host opens 31 subscription streams, and every write the
//! node's runtime makes is published to each of them. Before #3939 each stream
//! ran its scoped query for every update, in every collection, whether or not
//! its selection could return the changed document. This opens `N` streams on
//! a collection the measured writes never touch (`Other`) over the real HTTP
//! SSE handler, keeps one stream on the written collection (`Doc`) as a
//! control, and measures the process CPU per write of `Doc`: the write path
//! plus whatever the idle streams cost it. N is 0, 8, 16 and 31
//! (`DEFRA_SUBSCRIPTION_FANOUT_STREAMS`), 200 writes
//! (`DEFRA_SUBSCRIPTION_FANOUT_WRITES`) after a warm pass, 3 repetitions
//! (`DEFRA_SUBSCRIPTION_FANOUT_REPETITIONS`) on a fresh on-disk node.
//!
//! CPU is the whole process's user and system time (`RUSAGE_SELF`) divided
//! by the writes. The process runs the node and its client: the HTTP client
//! and the SSE readers parsing every delivered result count too, so this is
//! combined client and server CPU. The window ends once every
//! stream's handler has handled the last measured write: one `Other` write
//! after the measured ones is a barrier each idle stream delivers only after
//! the writes before it, so its own cost (one write, one query per idle
//! stream) is inside the window on every revision. The bench also checks the
//! streams' contract: the `Doc` stream receives one result per write, each
//! `Other` stream none but its barrier, no result carries errors, and no
//! stream stops before the bench cancels it.

use std::num::NonZeroUsize;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_node::{HttpConfig, Node};
use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max, percentile_ms, process_cpu_time};
use query::QueryRequest;
use regolith::sync::OnceCell;

mod common;

const DOC_STREAM: &str = "subscription { Doc { _docID label } }";
const OTHER_STREAM: &str = "subscription { Other { _docID label } }";
/// How long opening one stream may take, until its response headers arrive.
const OPEN_WAIT: Duration = Duration::from_secs(10);

struct Sample {
    cpu_ms_per_write: f64,
    latencies: Vec<Duration>,
    /// Results the control stream delivered for the measured writes.
    doc_events: usize,
    /// Results the idle streams delivered together for the measured writes,
    /// their barrier left out.
    other_events: usize,
}

/// What one stream's reader has seen.
#[derive(Default)]
struct StreamState {
    /// Successful `next` results.
    results: AtomicUsize,
    /// Why the stream stopped counting before the bench cancelled it: a
    /// result with GraphQL errors, a failed read, or the stream's end.
    failure: OnceCell<String>,
}

/// One open SSE stream: its reader task, and what it has seen.
struct OpenStream {
    reader: edge::Task<()>,
    state: Arc<StreamState>,
}

impl OpenStream {
    fn results(&self) -> usize {
        self.state.results.load(Ordering::Acquire)
    }
}

/// Open `query` as a server-sent event stream on `url`. The bus subscription
/// is registered before the response returns, so no write after this is
/// missed.
fn open_stream(
    client_edge: &edge::Edge,
    client: &net::http::Client,
    url: &str,
    query: &str,
) -> OpenStream {
    let body = serde_json::json!({ "query": query });
    // Bounded until the response headers arrive, not over the stream's body:
    // a stream lives as long as the sample does.
    let response = client_edge
        .block_on(nuclei::time::timeout(
            OPEN_WAIT,
            client
                .post(url)
                .header("Accept", "text/event-stream")
                .json(&body)
                .send(),
        ))
        .expect("the edge runs the request")
        .expect("the stream opens before the deadline")
        .expect("the stream opens");
    assert!(
        response.status().is_success(),
        "the stream was refused: {}",
        response.status()
    );
    let state = Arc::new(StreamState::default());
    let seen = state.clone();
    let reader = client_edge.spawn(async move {
        let mut response = response;
        let mut buffer = Vec::new();
        loop {
            let chunk = match response.chunk().await {
                Ok(Some(chunk)) => chunk,
                Ok(None) => {
                    let _ = seen.failure.set("the stream ended".to_owned());
                    return;
                }
                Err(error) => {
                    let _ = seen.failure.set(format!("the stream read failed: {error}"));
                    return;
                }
            };
            buffer.extend(chunk.iter().copied().filter(|byte| *byte != b'\r'));
            while let Some(end) = buffer.windows(2).position(|pair| pair == b"\n\n") {
                let frame: Vec<u8> = buffer.drain(..end + 2).collect();
                let frame = String::from_utf8_lossy(&frame);
                if !frame.lines().any(|line| line == "event: next") {
                    continue;
                }
                let data: Vec<&str> = frame
                    .lines()
                    .filter_map(|line| line.strip_prefix("data:"))
                    .map(str::trim_start)
                    .collect();
                let result: serde_json::Value = match serde_json::from_str(&data.join("\n")) {
                    Ok(result) => result,
                    Err(error) => {
                        let _ = seen.failure.set(format!("an unreadable result: {error}"));
                        return;
                    }
                };
                if let Some(errors) = result.get("errors").filter(|errors| !errors.is_null()) {
                    let _ = seen.failure.set(format!("a result with errors: {errors}"));
                    return;
                }
                seen.results.fetch_add(1, Ordering::Release);
            }
        }
    });
    OpenStream { reader, state }
}

async fn write(node: &Node, collection: &str, label: usize) -> Duration {
    let sent = Instant::now();
    let response = node
        .execute_request(QueryRequest::new(format!(
            r#"mutation {{ add_{collection}(input: {{label: "w{label}"}}) {{ _docID }} }}"#
        )))
        .await;
    assert!(
        response.errors.is_empty(),
        "write refused: {:?}",
        response.errors
    );
    sent.elapsed()
}

/// One fresh on-disk node, `streams` idle streams on `Other`, one on `Doc`,
/// then `writes` measured writes of `Doc`.
async fn run(client_edge: &edge::Edge, streams: usize, writes: usize) -> Sample {
    let directory = tempfile::tempdir().unwrap();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let node = Node::builder()
        .data_path(directory.path())
        .with_http(HttpConfig::with_listener(listener).unwrap())
        .build()
        .await
        .unwrap();
    // A node serves an application's whole schema: the written collection and
    // the ones idle streams follow.
    node.add_collection("type Doc { label: String } type Other { label: String }")
        .await
        .unwrap();

    // No total timeout: it would cover each stream's whole body, so a long
    // sample would fail. Opening is bounded by `OPEN_WAIT`, delivery by
    // `settle`.
    let client = net::http::Client::builder(client_edge.clone())
        .no_proxy()
        .connect_timeout(OPEN_WAIT)
        .build()
        .unwrap();
    let url = format!("http://{address}/api/v0/graphql");

    let mut opened = Vec::with_capacity(streams + 1);
    let control = open_stream(client_edge, &client, &url, DOC_STREAM);
    opened.push(control);
    for _ in 0..streams {
        opened.push(open_stream(client_edge, &client, &url, OTHER_STREAM));
    }

    // One untimed pass warms the caches the timed ones read. Its barrier is
    // past every stream's open check, which runs before its first update.
    let mut next = 0;
    for _ in 0..WARM_WRITES {
        write(&node, "Doc", next).await;
        next += 1;
    }
    write(&node, "Other", next).await;
    next += 1;
    settle(&opened, WARM_WRITES, 1).await;

    let (doc_before, other_before) = counts(&opened);
    let cpu = process_cpu_time().expect("process CPU time");
    let mut latencies = Vec::with_capacity(writes);
    for _ in 0..writes {
        latencies.push(write(&node, "Doc", next).await);
        next += 1;
    }
    // A write returns on commit; its event still has to reach every stream's
    // handler. The barrier, one `Other` write, is a result each idle stream
    // delivers only after it has handled every measured write before it
    // (skipped, or queried for no rows), and the control stream's last result
    // is the last measured write. The end CPU is read once both have arrived,
    // so the cost of every handler's work on the measured writes is counted on
    // either revision, and the event checks below are not a race.
    write(&node, "Other", next).await;
    settle(&opened, WARM_WRITES + writes, 2).await;
    let spent = process_cpu_time().unwrap() - cpu;
    let (doc_after, other_after) = counts(&opened);
    let doc_events = doc_after - doc_before;
    let other_events = other_after - other_before - streams;

    // Checked before the readers are cancelled: a stream that stopped on its
    // own fails the sample.
    for (index, stream) in opened.iter().enumerate() {
        if let Some(failure) = stream.state.failure.get() {
            panic!("stream {index} stopped before the sample ended: {failure}");
        }
    }
    for stream in &opened {
        stream.reader.abort();
    }
    assert_eq!(
        doc_events, writes,
        "the stream on the written collection must receive every write"
    );
    assert_eq!(
        other_events, 0,
        "a stream on another collection must receive no write"
    );

    node.shutdown().await.unwrap();
    Sample {
        cpu_ms_per_write: spent.as_secs_f64() * 1000.0 / writes as f64,
        latencies,
        doc_events,
        other_events,
    }
}

/// The untimed writes of `Doc` before the measured ones.
const WARM_WRITES: usize = 20;

/// Wait until the control stream has delivered `doc` results and every idle
/// stream `other`, or fail after 10 seconds or as soon as a stream stops:
/// delivery runs after the commit, not inside it.
async fn settle(opened: &[OpenStream], doc: usize, other: usize) {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some((index, failure)) = opened
            .iter()
            .enumerate()
            .find_map(|(index, stream)| stream.state.failure.get().map(|failure| (index, failure)))
        {
            panic!("stream {index} stopped: {failure}");
        }
        let behind =
            opened[0].results() < doc || opened[1..].iter().any(|stream| stream.results() < other);
        if !behind {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the streams did not settle: the control stream delivered {} of {doc} results, and the idle streams {:?} of {other}",
            opened[0].results(),
            opened[1..].iter().map(OpenStream::results).collect::<Vec<_>>()
        );
        nuclei::sleep(Duration::from_millis(5)).await;
    }
}

fn counts(opened: &[OpenStream]) -> (usize, usize) {
    let doc = opened[0].results();
    let other = opened[1..].iter().map(OpenStream::results).sum();
    (doc, other)
}

fn main() {
    // Zero streams is the control: the write path alone.
    let stream_counts: Vec<usize> = std::env::var("DEFRA_SUBSCRIPTION_FANOUT_STREAMS")
        .unwrap_or_else(|_| "0,8,16,31".into())
        .split(',')
        .map(|value| value.parse().expect("a stream count"))
        .collect();
    let writes = common::positive("DEFRA_SUBSCRIPTION_FANOUT_WRITES", 200);
    let repetitions = common::positive("DEFRA_SUBSCRIPTION_FANOUT_REPETITIONS", 3);
    let guard = common::load_guard();
    let client = edge::EdgeRuntime::start(edge::EdgeConfig {
        threads: NonZeroUsize::new(4),
        thread_name: "bench-client".to_string(),
        ..edge::EdgeConfig::default()
    })
    .expect("the client runtime starts");
    let client_edge = client.edge().clone();

    let mut family = Family::new(
        "GraphQL subscription fan-out",
        format!(
            "Process CPU per write (the embedded on-disk node behind its HTTP server, plus the in-process HTTP client and SSE readers), with N idle SSE subscription streams open on a collection the measured writes never touch and one on the written collection; {writes} writes per repetition, {repetitions} fresh-node repetitions. CPU is the whole process's user and system time per write, client and server combined."
        ),
    )
    .trust(if guard.passed {
        Trust::Clean
    } else {
        Trust::Contaminated
    });
    let mut groups = [
        Group::lower_better("CPU", "ms/write").over("idle streams"),
        Group::lower_better("write latency p50", "ms").over("idle streams"),
    ];
    for &streams in &stream_counts {
        let mut samples: [Vec<f64>; 2] = Default::default();
        for repetition in 0..repetitions {
            let sample = client_edge
                .block_on(run(&client_edge, streams, writes))
                .unwrap();
            let p50 = percentile_ms(&sample.latencies, 50);
            println!(
                "{}",
                serde_json::json!({
                    "subscription_fanout_sample": {
                        "streams": streams,
                        "repetition": repetition,
                        "writes": writes,
                        "cpu_ms_per_write": sample.cpu_ms_per_write,
                        "p50_ms": p50,
                        "doc_events": sample.doc_events,
                        "other_events": sample.other_events,
                    }
                })
            );
            samples[0].push(sample.cpu_ms_per_write);
            samples[1].push(p50);
        }
        for (group, mut samples) in groups.iter_mut().zip(samples) {
            let (lo, hi) = min_max(&samples);
            group.rows.push(
                Row::new(streams.to_string(), median(&mut samples))
                    .range(lo, hi)
                    .at(streams as f64),
            );
        }
    }
    for group in groups {
        family = family.group(group);
    }
    family.emit("subscription_fanout");
    client.shutdown().unwrap();
}
