//! What judging costs as one policy's log grows: a log shaped as a busy
//! collection writes it (a create per document, then grants on documents,
//! each operation on the log's single head, a few concurrent pairs), timed
//! one operation at a time. Run with `--ignored --nocapture` in release.

use std::time::Instant;

use relationship_log::{
    Action, Collection, Context, Create, DocBlock, Document, Domain, LogState, Operation,
    PermissionExpr, RelationRules, ResourceRules, Revision, Subject, Tuple, WRITE,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
struct T;

impl Domain for T {
    type OpId = String;
    type Actor = String;
    type Object = String;
    type Version = String;
    type BlockId = String;
}

const OWNER: &str = "did:key:owner";
const COLLECTION: &str = "collection";

fn context() -> Context<T> {
    let resource = ResourceRules::default()
        .relation("admin", RelationRules::actors())
        .relation("reader", RelationRules::actors().managed_by("admin"))
        .relation("writer", RelationRules::actors().managed_by("admin"))
        .expression(
            "read",
            PermissionExpr::Union(vec![
                PermissionExpr::relation("reader"),
                PermissionExpr::relation("writer"),
            ]),
        )
        .expression(WRITE, PermissionExpr::relation("writer"));
    Context::new(vec![Revision::new().resource("doc", resource)])
        .with_collection(
            COLLECTION.to_owned(),
            Collection {
                owner: OWNER.to_owned(),
                resource: "doc".to_owned(),
                start: 0,
            },
        )
        .expect("collection")
        .with_everyone("*".to_owned())
}

fn id(n: usize) -> String {
    format!("op{n:08}")
}

fn doc(n: usize) -> String {
    format!("doc{n:08}")
}

fn grant(n: usize, parents: Vec<String>, object: String, actor: String) -> Operation<T> {
    Operation {
        id: id(n),
        author: OWNER.to_owned(),
        parents,
        action: Action::Grant(Tuple {
            object,
            relation: "reader".to_owned(),
            subject: Subject::Actor(actor),
        }),
    }
}

fn create(n: usize, parents: Vec<String>, object: String) -> Operation<T> {
    Operation {
        id: id(n),
        author: OWNER.to_owned(),
        parents,
        action: Action::Create(Create {
            object,
            collection: COLLECTION.to_owned(),
            links: Vec::new(),
        }),
    }
}

fn report(label: &str, samples: &mut [f64]) {
    samples.sort_by(f64::total_cmp);
    let at = |p: f64| samples[((samples.len() - 1) as f64 * p) as usize];
    println!(
        "{label:<40} n={:<6} p50={:>9.1}us p99={:>9.1}us max={:>9.1}us",
        samples.len(),
        at(0.5),
        at(0.99),
        samples[samples.len() - 1]
    );
}

#[test]
#[ignore = "a cost probe, run by hand in release"]
fn cost_of_a_growing_log() {
    let documents: usize = std::env::var("DOCS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(10_000);
    let mut state = LogState::new(
        relationship_log::Log::new(Vec::<Operation<T>>::new()).expect("log"),
        context(),
    )
    .expect("state");
    let mut next = 0;
    let mut heads: Vec<String> = Vec::new();
    let mut add_create = Vec::new();
    let mut add_grant = Vec::new();
    let mut judge = Vec::new();
    let started = Instant::now();
    for d in 0..documents {
        // Every eighth document is written beside another: two operations
        // on the same heads, merged by the next one.
        let pair = d % 8 == 0;
        let parents = std::mem::take(&mut heads);
        let t = Instant::now();
        let one = create(next, parents.clone(), doc(d));
        state.add(one, Some(OWNER.to_owned())).expect("add");
        add_create.push(t.elapsed().as_secs_f64() * 1e6);
        heads.push(id(next));
        next += 1;
        if pair {
            let t = Instant::now();
            let one = grant(next, parents, doc(d), format!("did:key:r{d}"));
            state.add(one, None).expect("add");
            add_grant.push(t.elapsed().as_secs_f64() * 1e6);
            heads.push(id(next));
            next += 1;
        }
        let t = Instant::now();
        let parents = std::mem::take(&mut heads);
        let one = grant(next, parents, doc(d), "did:key:reader".to_owned());
        state.add(one, None).expect("add");
        add_grant.push(t.elapsed().as_secs_f64() * 1e6);
        heads.push(id(next));
        next += 1;
        if d % 97 == 0 {
            let t = Instant::now();
            let judged = state
                .judge_document(&Document {
                    object: doc(d),
                    blocks: vec![DocBlock {
                        id: format!("b{d}"),
                        author: OWNER.to_owned(),
                        parents: Vec::new(),
                        pin: heads.clone(),
                        delete: false,
                    }],
                })
                .expect("judge");
            assert!(judged.exists);
            judge.push(t.elapsed().as_secs_f64() * 1e6);
        }
    }
    println!(
        "built {documents} documents, {} operations in {:.2}s",
        state.log().len(),
        started.elapsed().as_secs_f64()
    );
    report("add create", &mut add_create);
    report("add grant", &mut add_grant);
    report("judge one document", &mut judge);

    let t = Instant::now();
    let copy = state.clone();
    println!("clone: {:.1}ms", t.elapsed().as_secs_f64() * 1e3);
    drop(copy);

    let t = Instant::now();
    let reached = state.reaching([&doc(documents / 2)]);
    println!(
        "reaching one object: {:.1}ms ({} objects)",
        t.elapsed().as_secs_f64() * 1e3,
        reached.len()
    );

    let mut revoke = Vec::new();
    for r in 0..5 {
        let t = Instant::now();
        let parents = std::mem::take(&mut heads);
        let one = Operation {
            id: id(next),
            author: OWNER.to_owned(),
            parents,
            action: Action::Revoke(Tuple {
                object: doc(r * 7),
                relation: "reader".to_owned(),
                subject: Subject::Actor("did:key:reader".to_owned()),
            }),
        };
        state.add(one, None).expect("add");
        revoke.push(t.elapsed().as_secs_f64() * 1e6);
        heads.push(id(next));
        next += 1;
    }
    report("add revoke", &mut revoke);

    let t = Instant::now();
    let ops: Vec<Operation<T>> = state.log().operations().cloned().collect();
    let rebuilt =
        LogState::new(relationship_log::Log::new(ops).expect("log"), context()).expect("state");
    println!(
        "whole log judged from scratch: {:.1}ms",
        t.elapsed().as_secs_f64() * 1e3
    );
    assert_eq!(
        rebuilt.evaluation().expect("evaluation"),
        state.evaluation().expect("evaluation")
    );
}
