//! What one more operation costs as a policy's relationship log grows: a
//! grant and a document's create recorded on top of logs of 10 to 10,000
//! operations. Ignored by default; run with `--run-ignored only` and read
//! the timings it prints.

use std::time::{Duration, Instant};

use cid::Cid;
use db::access::relationships::{ActionBody, CreateBody, SubjectBody, TupleBody};

use super::relationships::{did, node, op, Node};

const LENGTHS: [usize; 4] = [10, 100, 1_000, 10_000];
const BATCH: usize = 1_000;

fn grant(object: &str, byte: u8) -> ActionBody {
    ActionBody::Grant(TupleBody {
        object: object.to_owned(),
        relation: "reader".to_owned(),
        subject: SubjectBody::Actor(did(byte)),
    })
}

fn create(node: &Node, object: &str) -> ActionBody {
    ActionBody::Create(CreateBody {
        object: object.to_owned(),
        collection: node.collection.clone(),
        links: vec![],
    })
}

/// Grow the log to `length` operations, in batches, each on the one before.
async fn grow(node: &Node, length: usize) -> Cid {
    let (mut last, created) = op(node, 1, create(node, "D"), &[]);
    let mut batch = vec![created];
    for at in 1..length {
        let (cid, blocks) = op(node, 1, grant("D", 2 + (at % 50) as u8), &[last]);
        last = cid;
        batch.push(blocks);
        if batch.len() == BATCH {
            node.db
                .receive_relationship_operations(&node.policy, std::mem::take(&mut batch))
                .await
                .unwrap();
        }
    }
    if !batch.is_empty() {
        node.db
            .receive_relationship_operations(&node.policy, batch)
            .await
            .unwrap();
    }
    last
}

async fn timed(node: &Node, action: ActionBody, parent: Cid) -> (Cid, Duration) {
    let (cid, blocks) = op(node, 1, action, &[parent]);
    let started = Instant::now();
    node.db
        .receive_relationship_operations(&node.policy, vec![blocks])
        .await
        .unwrap();
    (cid, started.elapsed())
}

#[test]
#[ignore = "a timing, read by hand"]
fn one_more_grant_and_create_as_the_log_grows() {
    workers::block_on(async {
        for length in LENGTHS {
            let node = node().await;
            let last = grow(&node, length).await;
            let (last, grant_time) = timed(&node, grant("D", 60), last).await;
            let (_, create_time) = timed(&node, create(&node, &format!("E{length}")), last).await;
            println!(
                "log of {length:>6} operations: one grant {:>10.3} ms, one create {:>10.3} ms",
                grant_time.as_secs_f64() * 1e3,
                create_time.as_secs_f64() * 1e3,
            );
        }
    })
    .unwrap()
}
