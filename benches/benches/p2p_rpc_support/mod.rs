//! What `p2p_rpc` measures with: the roads to the node, the calls made along
//! them and the settings a run takes from its environment.

mod report;
mod rig;
mod settings;
mod setup;

use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use defra_node::{PeerClient, QueryRequest, QueryResponse};

pub use report::Cells;
pub use rig::Rig;
pub use settings::Settings;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Path {
    Http,
    Direct,
    Relay,
}

impl Path {
    pub const ALL: [Path; 3] = [Path::Http, Path::Direct, Path::Relay];

    pub fn name(self) -> &'static str {
        match self {
            Path::Http => "http",
            Path::Direct => "direct",
            Path::Relay => "relay",
        }
    }

    /// What the road is, for a table's note.
    pub fn describe(self) -> &'static str {
        match self {
            Path::Http => "HTTP with kept-alive connections",
            Path::Direct => "P2P direct (IPv6 loopback)",
            Path::Relay => "P2P through a relay hub (no direct path)",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Operation {
    Small,
    Large,
    Create,
}

impl Operation {
    pub const ALL: [Operation; 3] = [Operation::Small, Operation::Large, Operation::Create];

    pub fn name(self) -> &'static str {
        match self {
            Operation::Small => "small",
            Operation::Large => "large",
            Operation::Create => "create",
        }
    }
}

/// How many topics the server tracks. A node tracks one per document, and
/// the endpoint walks them on every wake, so what a P2P call costs depends
/// on it; HTTP does not. `Few` is the server as `fill` leaves it, `Full` has
/// the default ceiling of `PincConfig::max_topics` reached.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Topics {
    Few,
    Full,
}

impl Topics {
    pub const ALL: [Topics; 2] = [Topics::Few, Topics::Full];

    pub fn name(self) -> &'static str {
        match self {
            Topics::Few => "few",
            Topics::Full => "full",
        }
    }
}

/// What a caller sends: the GraphQL of the three operations.
#[derive(Clone)]
pub struct Queries {
    pub small: String,
    pub large: String,
}

impl Queries {
    pub fn text(&self, operation: Operation, tag: &str) -> String {
        match operation {
            Operation::Small => self.small.clone(),
            Operation::Large => self.large.clone(),
            Operation::Create => {
                format!(r#"mutation {{ add_Created(input: [{{label: "{tag}"}}]) {{ _docID }} }}"#)
            }
        }
    }
}

/// One road to the node.
#[derive(Clone)]
pub enum Caller {
    Http {
        client: net::http::Client,
        url: String,
        auth: String,
    },
    Peer(PeerClient),
}

impl Caller {
    pub async fn call(&self, query: String) -> Result<QueryResponse, String> {
        let response: QueryResponse = match self {
            Caller::Http { client, url, auth } => {
                let body = serde_json::json!({ "query": query }).to_string();
                let response = client
                    .post(url)
                    .header("Authorization", auth.as_str())
                    .header("Content-Type", "application/json")
                    .body(body)
                    .send()
                    .await
                    .map_err(|error| error.to_string())?;
                let status = response.status().as_u16();
                let bytes = response.bytes().await.map_err(|error| error.to_string())?;
                if !(200..300).contains(&status) {
                    return Err(format!("{status} {}", String::from_utf8_lossy(&bytes)));
                }
                serde_json::from_slice(&bytes).map_err(|error| error.to_string())?
            }
            Caller::Peer(client) => client
                .execute(QueryRequest::new(query), None)
                .await
                .map_err(|error| error.to_string())?,
        };
        match response.has_errors() {
            true => Err(format!("{:?}", response.errors)),
            false => Ok(response),
        }
    }
}

pub struct Sample {
    pub elapsed: Duration,
    pub latencies: Vec<Duration>,
    /// Calls per second while every caller still had a call to make: the
    /// calls finished by the time the last call started, over that time. The
    /// last calls run with fewer callers than the rest and are left out.
    pub per_second: f64,
    pub failures: usize,
    pub first_failure: Option<String>,
    /// The calls the phase was asked to make.
    pub wanted: usize,
}

impl Sample {
    /// Calls that were made, failed or not.
    pub fn made(&self) -> usize {
        self.latencies.len() + self.failures
    }

    /// What is wrong with the phase, if anything: the first failure, or that
    /// it stopped at its deadline before it made every call it was asked for.
    pub fn problem(&self) -> Option<String> {
        if let Some(first) = &self.first_failure {
            return Some(first.clone());
        }
        (self.made() < self.wanted).then(|| {
            format!(
                "stopped at its limit after {} of {} calls",
                self.made(),
                self.wanted
            )
        })
    }

    /// Counts a failure that is not a call's.
    pub fn fail(&mut self, why: String) {
        self.failures += 1;
        self.first_failure.get_or_insert(why);
    }
}

/// A phase stops starting calls at its deadline, so a path that stalls on
/// every call ends a cell in a minute and not in hours. The calls it did not
/// start are not counted as failures: a phase that made fewer calls than it
/// wanted is not `clean`.
pub const PHASE_LIMIT: Duration = Duration::from_secs(45);

/// What one phase does: `calls` calls of `operation` by `callers` callers,
/// named `tag` in what they create, none started after `deadline`.
#[derive(Clone, Copy)]
pub struct Phase<'a> {
    pub operation: Operation,
    pub callers: usize,
    pub calls: usize,
    pub tag: &'a str,
    pub deadline: Instant,
}

/// `callers` tasks of the network runtime that share `calls` calls: each takes
/// the next one when its last is done, so all of them are busy until the calls
/// run out. A failed call is counted and its first error kept, not timed, so a
/// path that fails shows it rather than a fast average.
pub async fn phase(
    edge: &edge::Edge,
    caller: &Caller,
    queries: &Queries,
    plan: &Phase<'_>,
) -> Sample {
    let Phase {
        operation,
        callers,
        calls,
        tag,
        deadline,
    } = *plan;
    let next = Arc::new(AtomicUsize::new(0));
    let start = Instant::now();
    let tasks: Vec<_> = (0..callers)
        .map(|index| {
            let (caller, queries, tag) = (caller.clone(), queries.clone(), tag.to_owned());
            let next = next.clone();
            edge.spawn(async move {
                let mut made = Vec::new();
                let mut failures = 0;
                let mut first = None;
                loop {
                    let call = next.fetch_add(1, Ordering::Relaxed);
                    if call >= calls || Instant::now() > deadline {
                        break;
                    }
                    let query = queries.text(operation, &format!("{tag}-{index}-{call}"));
                    let sent = Instant::now();
                    match caller.call(query).await {
                        Ok(_) => made.push((sent.duration_since(start), sent.elapsed())),
                        Err(error) => {
                            failures += 1;
                            first.get_or_insert(error);
                        }
                    }
                }
                (made, failures, first)
            })
        })
        .collect();
    let mut sample = Sample {
        elapsed: Duration::ZERO,
        latencies: Vec::with_capacity(calls),
        per_second: 0.0,
        failures: 0,
        first_failure: None,
        wanted: calls,
    };
    let mut made = Vec::with_capacity(calls);
    for task in tasks {
        let (each, failures, first) = task.await.expect("a caller task ends");
        made.extend(each);
        sample.failures += failures;
        sample.first_failure = sample.first_failure.take().or(first);
    }
    sample.elapsed = start.elapsed();
    sample.latencies = made.iter().map(|(_, latency)| *latency).collect();
    let last_start = made.iter().map(|(at, _)| *at).max().unwrap_or_default();
    let finished = made
        .iter()
        .filter(|(at, took)| *at + *took <= last_start)
        .count();
    if !last_start.is_zero() {
        sample.per_second = finished as f64 / last_start.as_secs_f64();
    }
    sample
}

pub fn uptime() -> String {
    Command::new("uptime")
        .output()
        .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_owned())
        .unwrap_or_else(|error| format!("uptime failed: {error}"))
}
