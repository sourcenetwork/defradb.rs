//! The same requests through a whole node, compiled queries off against on.
//!
//! `cargo bench -p benches --bench compiled_query_node`
//!
//! Two in-memory nodes hold the same 5,000 documents. Every request is client-written text sent
//! through `Node::execute`, the worker path with the node's transaction registry.

use std::hint::black_box;
use std::sync::Arc;
use std::time::Instant;

use defra_node::Node;
use defra_perf::emit::{Family, Group, Row};
use defra_perf::measure::{self, CountingAllocator};
use serde_json::Value;

#[global_allocator]
static ALLOC: CountingAllocator<mimalloc::MiMalloc> = CountingAllocator(mimalloc::MiMalloc);

const DOCS: usize = 5_000;
const BATCH: usize = 500;
const WARMUP: usize = 20;
const CALLERS: usize = 16;
const CONCURRENT_REQUESTS: usize = 20_000;
const SDL: &str = "type User { name: String age: Int @index city: String }";

struct Shape {
    name: &'static str,
    text: &'static str,
    ordered: bool,
    requests: usize,
}

const SHAPES: [Shape; 6] = [
    Shape {
        name: "scan_all",
        text: "query { User { name age city } }",
        ordered: false,
        requests: 2_000,
    },
    Shape {
        name: "count_all",
        text: "query { COUNT(User: {}) }",
        ordered: false,
        requests: 2_000,
    },
    Shape {
        name: "filter_eq",
        text: r#"query { User(filter: {city: {_eq: "city-3"}}) { name age } }"#,
        ordered: false,
        requests: 2_000,
    },
    Shape {
        name: "indexed_eq",
        text: "query { User(filter: {age: {_eq: 33}}) { name city } }",
        ordered: false,
        requests: 20_000,
    },
    Shape {
        name: "indexed_order_limit",
        text: "query { User(order: {age: DESC}, limit: 20) { name age } }",
        ordered: true,
        requests: 20_000,
    },
    Shape {
        name: "limit_10",
        text: "query { User(limit: 10) { name age } }",
        ordered: false,
        requests: 20_000,
    },
];

async fn node(compiled: bool) -> Node {
    let node = Node::builder()
        .with_compiled_queries(compiled)
        .with_compiled_query_sharing(false)
        .build()
        .await
        .unwrap();
    node.add_collection(SDL).await.unwrap();
    for start in (0..DOCS).step_by(BATCH) {
        let inputs: Vec<String> = (start..(start + BATCH).min(DOCS))
            .map(|i| {
                format!(
                    r#"{{name: "person-{i}", age: {}, city: "city-{}"}}"#,
                    i % 80,
                    i % 10
                )
            })
            .collect();
        let response = node
            .execute(&format!(
                "mutation {{ add_User(input: [{}]) {{ _docID }} }}",
                inputs.join(", ")
            ))
            .await;
        assert!(!response.has_errors(), "seeding: {:?}", response.errors);
    }
    node
}

fn canonical(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), canonical(v))).collect())
        }
        Value::Array(items) => {
            let mut items: Vec<String> = items.iter().map(|v| canonical(v).to_string()).collect();
            items.sort();
            Value::Array(
                items
                    .iter()
                    .map(|s| serde_json::from_str(s).unwrap())
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

async fn data_of(node: &Node, text: &str) -> Value {
    let response = node.execute(text).await;
    assert!(!response.has_errors(), "`{text}`: {:?}", response.errors);
    response.data.expect("response data")
}

async fn median_us(node: &Node, text: &str, requests: usize) -> f64 {
    let mut samples = Vec::with_capacity(requests);
    for _ in 0..requests {
        let start = Instant::now();
        let response = node.execute(text).await;
        let elapsed = start.elapsed();
        black_box(response);
        samples.push(elapsed.as_nanos());
    }
    samples.sort_unstable();
    samples[samples.len() / 2] as f64 / 1000.0
}

async fn allocations(node: &Node, text: &str) -> u64 {
    measure::reset();
    let response = node.execute(text).await;
    let count = measure::taken().count;
    black_box(response);
    count
}

fn requests_per_second(node: &Arc<Node>, text: &'static str) -> f64 {
    let per_caller = CONCURRENT_REQUESTS / CALLERS;
    let start = Instant::now();
    let handles: Vec<_> = (0..CALLERS)
        .map(|_| {
            let node = node.clone();
            std::thread::spawn(move || {
                workers::block_on(async {
                    for _ in 0..per_caller {
                        let response = node.execute(text).await;
                        assert!(!response.has_errors(), "`{text}`: {:?}", response.errors);
                        black_box(response);
                    }
                })
                .unwrap();
            })
        })
        .collect();
    for handle in handles {
        handle.join().unwrap();
    }
    CONCURRENT_REQUESTS as f64 / start.elapsed().as_secs_f64()
}

fn main() {
    let start = Instant::now();
    println!("# Compiled queries through a whole node (--release)");
    println!("\n## Whole node ({DOCS} docs, one caller)");
    println!(
        "Hardware threads: {}. The node does not report how many workers it started.\n",
        std::thread::available_parallelism().map_or(0, |n| n.get())
    );
    println!("| Shape | Requests | Compiled off (µs) | Compiled on (µs) | Speedup | Allocs off | Allocs on |");
    println!("|---|---:|---:|---:|---:|---:|---:|");
    let (off, on) = workers::block_on(async { (node(false).await, node(true).await) }).unwrap();
    let mut off_time = Group::lower_better("One caller, compiled queries off", "µs");
    let mut on_time = Group::lower_better("One caller, compiled queries on", "µs");
    let mut off_allocations = Group::lower_better(
        "Allocations per request, compiled queries off",
        "allocations",
    );
    let mut on_allocations = Group::lower_better(
        "Allocations per request, compiled queries on",
        "allocations",
    );
    workers::block_on(async {
        for shape in &SHAPES {
            let (a, b) = (data_of(&off, shape.text).await, data_of(&on, shape.text).await);
            if shape.ordered {
                assert_eq!(a, b, "`{}` differs", shape.name);
            } else {
                assert_eq!(canonical(&a), canonical(&b), "`{}` differs", shape.name);
            }
            for _ in 0..WARMUP {
                black_box(off.execute(shape.text).await);
                black_box(on.execute(shape.text).await);
            }
            let off_us = median_us(&off, shape.text, shape.requests).await;
            let on_us = median_us(&on, shape.text, shape.requests).await;
            let (off_allocs, on_allocs) = (
                allocations(&off, shape.text).await,
                allocations(&on, shape.text).await,
            );
            off_time.rows.push(Row::new(shape.name, off_us));
            on_time.rows.push(Row::new(shape.name, on_us));
            off_allocations.rows.push(Row::new(shape.name, off_allocs as f64));
            on_allocations.rows.push(Row::new(shape.name, on_allocs as f64));
            println!(
                "| `{}` | {} | {off_us:.2} | {on_us:.2} | **{:.2}x** | {off_allocs} | {on_allocs} |",
                shape.name,
                shape.requests,
                off_us / on_us.max(0.001),
            );
        }
    })
    .unwrap();

    println!("\n## Whole node, {CALLERS} callers ({DOCS} docs)");
    println!("| Shape | Compiled off (requests/s) | Compiled on (requests/s) | Ratio |");
    println!("|---|---:|---:|---:|");
    let (off, on) = (Arc::new(off), Arc::new(on));
    let mut off_rates = Group::higher_better("16 callers, compiled queries off", "requests/s");
    let mut on_rates = Group::higher_better("16 callers, compiled queries on", "requests/s");
    for name in ["indexed_eq", "limit_10"] {
        let text = SHAPES.iter().find(|s| s.name == name).unwrap().text;
        for node in [&off, &on] {
            requests_per_second(node, text);
        }
        let off_rate = requests_per_second(&off, text);
        let on_rate = requests_per_second(&on, text);
        off_rates.rows.push(Row::new(name, off_rate));
        on_rates.rows.push(Row::new(name, on_rate));
        println!(
            "| `{name}` | {off_rate:.0} | {on_rate:.0} | **{:.2}x** |",
            on_rate / off_rate.max(0.001)
        );
    }
    println!("\nCompleted in {:.2}s.", start.elapsed().as_secs_f64());
    Family::new(
        "Compiled queries through a whole node",
        format!("The same requests against {DOCS} documents, compiled queries off against on."),
    )
    .group(off_time)
    .group(on_time)
    .group(off_allocations)
    .group(on_allocations)
    .group(off_rates)
    .group(on_rates)
    .emit("compiled_query_node");
}
