//! What the rounds measured: one JSON line per sample as it lands, a table
//! at the end and the families the dashboard reads.

use defra_perf::emit::{Family, Group, Row, Trust};
use defra_perf::measure::{median, min_max, percentile_ms};

use super::{Operation, Path, Sample, Settings, Topics};

/// What the rounds of one cell measured. A round that failed a call, or made
/// fewer than the calls it was asked for, is counted and described but adds
/// nothing to the numbers: they are the clean rounds'.
#[derive(Default)]
struct Cell {
    p50: Vec<f64>,
    p99: Vec<f64>,
    per_second: Vec<f64>,
    calls: usize,
    failures: usize,
    unclean: usize,
    problem: Option<String>,
}

type Key = (Topics, Operation, usize, Path);

#[derive(Default)]
pub struct Cells(Vec<(Key, Cell)>);

fn spread(values: &[f64], digits: usize) -> String {
    let mut sorted = values.to_vec();
    let (lo, hi) = min_max(values);
    format!(
        "{:.digits$} [{lo:.digits$}-{hi:.digits$}]",
        median(&mut sorted)
    )
}

impl Cells {
    fn find(&self, key: Key) -> Option<&Cell> {
        self.0.iter().find(|(seen, _)| *seen == key).map(|(_, c)| c)
    }

    /// Adds one round's sample of a cell and prints it. `allocations` is the
    /// whole process's (server, callers and hub), per call.
    pub fn record(&mut self, round: usize, key: Key, sample: &Sample, allocations: u64) {
        let at = match self.0.iter().position(|(seen, _)| *seen == key) {
            Some(at) => at,
            None => {
                self.0.push((key, Cell::default()));
                self.0.len() - 1
            }
        };
        let cell = &mut self.0[at].1;
        let problem = sample.problem();
        let calls = sample.latencies.len();
        // A percentile of no call is nothing to measure: the cell is not clean.
        let percentiles = (calls > 0).then(|| {
            (
                percentile_ms(&sample.latencies, 50),
                percentile_ms(&sample.latencies, 99),
            )
        });
        println!(
            "{}",
            serde_json::json!({ "p2p_rpc_sample": {
                "topics": key.0.name(),
                "operation": key.1.name(),
                "callers": key.2,
                "path": key.3.name(),
                "round": round,
                "calls": calls,
                "wanted": sample.wanted,
                "failures": sample.failures,
                "problem": problem,
                "p50_ms": percentiles.map(|(p50, _)| p50),
                "p99_ms": percentiles.map(|(_, p99)| p99),
                "calls_per_s": sample.per_second,
                "allocations_per_call": allocations as f64 / sample.made().max(1) as f64,
            } })
        );
        cell.failures += sample.failures;
        let (Some((p50, p99)), None) = (percentiles, &problem) else {
            cell.unclean += 1;
            cell.problem = cell.problem.take().or(problem);
            return;
        };
        cell.calls += calls;
        cell.p50.push(p50);
        cell.p99.push(p99);
        cell.per_second.push(sample.per_second);
    }

    /// How many cells had a round that was not clean.
    pub fn unclean(&self) -> usize {
        self.0.iter().filter(|(_, cell)| cell.unclean > 0).count()
    }

    /// A table per operation: each cell is the median across its clean
    /// rounds, with the lowest and highest beside it, and what failed.
    pub fn print(&self, settings: &Settings) {
        for (topics, operation) in settings.series() {
            println!(
                "\n{} calls, {} topics ({} rounds; median [lowest-highest clean round])",
                operation.name(),
                topics.name(),
                settings.rounds
            );
            if topics == Topics::Full && settings.paths.contains(&Path::Relay) {
                println!("(relay not run in this stage)");
            }
            println!("callers | path   | calls  | p50 ms | p99 ms | calls/s | rounds not clean");
            for &count in &settings.callers {
                for &path in &settings.paths {
                    let Some(cell) = self.find((topics, operation, count, path)) else {
                        continue;
                    };
                    let unclean = match &cell.problem {
                        Some(problem) => format!(
                            "{} of {} ({} failed calls: {problem})",
                            cell.unclean, settings.rounds, cell.failures
                        ),
                        None => "0".to_owned(),
                    };
                    if cell.p50.is_empty() {
                        println!(
                            "{count:>7} | {:<6} | no clean round | {unclean}",
                            path.name()
                        );
                        continue;
                    }
                    println!(
                        "{count:>7} | {:<6} | {:>6} | {} | {} | {} | {unclean}",
                        path.name(),
                        cell.calls,
                        spread(&cell.p50, 3),
                        spread(&cell.p99, 3),
                        spread(&cell.per_second, 0),
                    );
                }
            }
        }
    }

    /// One family per operation and count of topics, a group per path and
    /// metric, the median of the rounds with their range. A cell with a round
    /// that was not clean is left out and the family says so and is not
    /// trusted: its numbers are in the printed table, with what went wrong.
    pub fn emit(&self, settings: &Settings, trust: Trust, load: &str) {
        for (topics, operation) in settings.series() {
            let mut groups = 0;
            let present: Vec<Path> = settings
                .paths
                .iter()
                .copied()
                .filter(|&path| {
                    settings
                        .callers
                        .iter()
                        .any(|&count| self.find((topics, operation, count, path)).is_some())
                })
                .collect();
            let left_out: Vec<String> = present
                .iter()
                .flat_map(|&path| {
                    settings.callers.iter().filter_map(move |&count| {
                        let cell = self.find((topics, operation, count, path))?;
                        (cell.unclean > 0).then(|| format!("{} at {count} callers", path.name()))
                    })
                })
                .collect();
            let roads: Vec<&str> = present.iter().map(|path| path.describe()).collect();
            let mut note = format!(
                "One node with node access control on, called by its owner over loopback: {}; {} rounds, paths interleaved. Server, callers and hub on runtimes of their own, one machine, no network latency. The server allows 128 calls per P2P peer. Load: {load}.",
                roads.join(", "),
                settings.rounds
            );
            let trust = if left_out.is_empty() {
                trust
            } else {
                note.push_str(&format!(
                    " Left out for calls that failed or did not finish: {}.",
                    left_out.join(", ")
                ));
                Trust::Contaminated
            };
            let mut family = Family::new(
                format!(
                    "P2P RPC against HTTP, {} calls, {} topics on the server",
                    operation.name(),
                    topics.name()
                ),
                note,
            )
            .trust(trust);
            for metric in ["p50", "p99", "calls"] {
                for &path in &present {
                    let name = format!("{} {metric}", path.name());
                    let mut group = match metric {
                        "calls" => Group::higher_better(name, "calls/s"),
                        _ => Group::lower_better(name, "ms"),
                    }
                    .over("callers");
                    let mut rows = 0;
                    for &count in &settings.callers {
                        let Some(cell) = self.find((topics, operation, count, path)) else {
                            continue;
                        };
                        let mut values = match metric {
                            "p50" => cell.p50.clone(),
                            "p99" => cell.p99.clone(),
                            _ => cell.per_second.clone(),
                        };
                        if values.is_empty() || cell.unclean > 0 {
                            continue;
                        }
                        let (lo, hi) = min_max(&values);
                        group = group.row(
                            Row::new(count.to_string(), median(&mut values))
                                .range(lo, hi)
                                .at(count as f64),
                        );
                        rows += 1;
                    }
                    if rows > 0 {
                        family = family.group(group);
                        groups += 1;
                    }
                }
            }
            // The dashboard refuses a family that was collected with no group:
            // a series that has no clean cell says so in the table alone.
            if groups > 0 {
                family.emit(&format!("p2p_rpc_{}_{}", operation.name(), topics.name()));
            }
        }
    }
}
