//! The judged state a node grows one operation at a time, as it receives
//! them and as it catches a kept state up with what its view holds, against
//! the whole log judged at once (the oracle), on random logs: forks, merges,
//! withdrawals and grants again, managers, usersets, links, second creates,
//! bumps to a second revision, and documents whose blocks pin random views,
//! with finalizers' stamps and deletes. After every operation the two agree
//! on every operation's validity, intake and finality, on what the whole log
//! says, on every permission of every actor on every object, and on every
//! block of every document. The log's causal pasts are checked against a
//! walk of the parents.

use std::collections::{BTreeMap, BTreeSet};

use proptest::prelude::*;
use relationship_log::{
    Action, Bump, Collection, Context, Create, CreateExpr, DocBlock, Document, Domain, Link, Log,
    LogState, Operation, PermissionExpr, RelationRules, ResourceRules, Revision, Subject, Tuple,
    DECRYPT, FINALIZE, READ, SHARE, WRITE,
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

const OWNER: &str = "O";
const ACTORS: [&str; 4] = ["O", "A", "B", "*"];
const DOCS: &str = "docs";
const GROUPS: &str = "groups";
const VERSION: &str = "v2";
const PERMISSIONS: [&str; 5] = [READ, WRITE, FINALIZE, SHARE, DECRYPT];

/// A small deterministic generator, so a failing seed replays.
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    fn pick<'a, V>(&mut self, items: &'a [V]) -> &'a V {
        &items[self.below(items.len())]
    }
}

/// One revision of a policy with a `doc` resource (owner, `admin` managing
/// `reader`, `writer` and `finalizer`, usersets of a group's `member`, a
/// `parent` link) and a `group` resource (`manager` managing `member`).
fn revision(rng: &mut Rng, second: bool) -> Revision {
    let mut reader = RelationRules::actors().managed_by("admin");
    let mut writer = RelationRules::actors().managed_by("admin");
    if rng.chance(70) {
        reader = reader.userset("group", "member");
    }
    if rng.chance(50) {
        writer = writer.userset("group", "member");
    }
    if second && rng.chance(50) {
        writer = writer.managed_by("reader");
    }
    let mut finalizer = RelationRules::actors().authority();
    if rng.chance(60) {
        finalizer = finalizer.managed_by("admin");
    }
    let mut read = vec![
        PermissionExpr::relation("reader"),
        PermissionExpr::relation("writer"),
    ];
    if rng.chance(50) {
        read.push(PermissionExpr::Arrow {
            link: "parent".to_owned(),
            permission: READ.to_owned(),
        });
    }
    let mut update = vec![PermissionExpr::relation("writer")];
    if rng.chance(40) {
        update.push(PermissionExpr::Arrow {
            link: "parent".to_owned(),
            permission: WRITE.to_owned(),
        });
    }
    let mut doc = ResourceRules::default()
        .relation("admin", RelationRules::actors())
        .relation("reader", reader)
        .relation("writer", writer)
        .relation("finalizer", finalizer)
        .relation("creator", RelationRules::actors().authority())
        .relation("weak", RelationRules::actors())
        .relation("parent", RelationRules::default())
        .permission("edit", ["writer"])
        .expression(READ, PermissionExpr::Union(read))
        .expression(WRITE, PermissionExpr::Union(update))
        .expression(FINALIZE, PermissionExpr::relation("finalizer"));
    if rng.chance(30) {
        doc = doc.expression(
            SHARE,
            PermissionExpr::Difference(
                Box::new(PermissionExpr::relation("reader")),
                Box::new(PermissionExpr::relation("writer")),
            ),
        );
    }
    if second && rng.chance(60) {
        doc = doc.create(CreateExpr::Union(vec![
            CreateExpr::relation("creator"),
            CreateExpr::arrow("parent", "edit"),
        ]));
        if rng.chance(70) {
            doc = doc.weak_create(CreateExpr::relation("weak"));
        }
    }
    let group = ResourceRules::default()
        .relation("manager", RelationRules::actors())
        .relation("member", RelationRules::actors().managed_by("manager"))
        .expression(READ, PermissionExpr::relation("member"));
    Revision::new()
        .resource("doc", doc)
        .resource("group", group)
}

fn context(rng: &mut Rng) -> Context<T> {
    let first = revision(rng, false);
    let second = revision(rng, true);
    let mut context = Context::new(vec![first, second])
        .with_version(VERSION.to_owned(), 1)
        .expect("version")
        .with_collection(
            DOCS.to_owned(),
            Collection {
                owner: OWNER.to_owned(),
                resource: "doc".to_owned(),
                start: 0,
            },
        )
        .expect("collection")
        .with_collection(
            GROUPS.to_owned(),
            Collection {
                owner: OWNER.to_owned(),
                resource: "group".to_owned(),
                start: 0,
            },
        )
        .expect("collection");
    if rng.chance(70) {
        context = context.with_everyone("*".to_owned());
    }
    context
}

struct Case {
    context: Context<T>,
    /// In the order they were written; each after its parents.
    ops: Vec<Operation<T>>,
    /// Each object's creator, as its first block binds it.
    creators: BTreeMap<String, String>,
    documents: Vec<Document<T>>,
    objects: Vec<String>,
}

fn grant_or_revoke(rng: &mut Rng, objects: &[String], groups: &[String]) -> Action<T> {
    let object = if rng.chance(85) || objects.is_empty() {
        if objects.is_empty() || rng.chance(15) {
            if rng.chance(50) {
                DOCS.to_owned()
            } else {
                GROUPS.to_owned()
            }
        } else {
            rng.pick(objects).clone()
        }
    } else {
        "nowhere".to_owned()
    };
    let relation = if object.starts_with('g') || object == GROUPS {
        *rng.pick(&["member", "manager", "member", "reader"])
    } else {
        *rng.pick(&[
            "reader",
            "writer",
            "finalizer",
            "admin",
            "creator",
            "weak",
            "reader",
            "writer",
            "member",
        ])
    };
    let subject = if !groups.is_empty() && rng.chance(25) {
        Subject::Userset {
            object: rng.pick(groups).clone(),
            relation: "member".to_owned(),
        }
    } else {
        Subject::Actor((*rng.pick(&ACTORS)).to_owned())
    };
    let tuple = Tuple {
        object,
        relation: relation.to_owned(),
        subject,
    };
    if rng.chance(35) {
        Action::Revoke(tuple)
    } else {
        Action::Grant(tuple)
    }
}

fn case(seed: u64) -> Case {
    let mut rng = Rng(seed);
    let context = context(&mut rng);
    let count = 6 + rng.below(30);
    let mut ops: Vec<Operation<T>> = Vec::new();
    let mut heads: Vec<String> = Vec::new();
    let mut docs: Vec<String> = Vec::new();
    let mut groups: Vec<String> = Vec::new();
    let mut creators: BTreeMap<String, String> = BTreeMap::new();
    let mut creates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    // A request that creates several documents writes a chain: its first
    // create on the heads, each later one on the create before it, by one
    // author, often linking to a document the request created just before.
    let mut request_left = 0usize;
    let mut request_author = OWNER.to_owned();
    for n in 0..count {
        let id = format!("op{n:02}");
        let chained = request_left > 0 && !ops.is_empty();
        if chained {
            request_left -= 1;
        } else if rng.chance(12) {
            request_left = 1 + rng.below(4);
            request_author = (*rng.pick(&ACTORS[..3])).to_owned();
        }
        let in_request = chained || request_left > 0;
        let parents: Vec<String> = match rng.below(10) {
            _ if chained => vec![ops
                .last()
                .expect("a request's create follows one")
                .id
                .clone()],
            0..=6 => heads.clone(),
            7 | 8 => heads.iter().filter(|_| rng.chance(50)).cloned().collect(),
            _ if !ops.is_empty() => vec![rng.pick(&ops).id.clone()],
            _ => Vec::new(),
        };
        let author = if in_request {
            request_author.clone()
        } else if rng.chance(55) {
            OWNER.to_owned()
        } else {
            (*rng.pick(&ACTORS[1..3])).to_owned()
        };
        let mut objects: Vec<String> = docs.clone();
        objects.extend(groups.iter().cloned());
        let shape = if in_request { 0 } else { rng.below(20) };
        let action = match shape {
            0 if in_request => {
                let object = format!("d{}", docs.len());
                let links = match docs.last() {
                    Some(last) if rng.chance(60) => vec![Link {
                        relation: "parent".to_owned(),
                        object: last.clone(),
                    }],
                    _ => Vec::new(),
                };
                creators.insert(object.clone(), author.clone());
                docs.push(object.clone());
                Action::Create(Create {
                    object,
                    collection: DOCS.to_owned(),
                    links,
                })
            }
            0..=4 => {
                let object = format!("d{}", docs.len());
                let links = if !docs.is_empty() && rng.chance(40) {
                    vec![Link {
                        relation: "parent".to_owned(),
                        object: rng.pick(&docs).clone(),
                    }]
                } else {
                    Vec::new()
                };
                creators.insert(object.clone(), author.clone());
                docs.push(object.clone());
                Action::Create(Create {
                    object,
                    collection: DOCS.to_owned(),
                    links,
                })
            }
            5 => {
                let object = format!("g{}", groups.len());
                creators.insert(object.clone(), OWNER.to_owned());
                groups.push(object.clone());
                Action::Create(Create {
                    object,
                    collection: GROUPS.to_owned(),
                    links: Vec::new(),
                })
            }
            6 if !docs.is_empty() => {
                // A second create of a document: by its creator, the same or
                // with other links, or by someone else.
                let object = rng.pick(&docs).clone();
                let links = if rng.chance(50) {
                    vec![Link {
                        relation: "parent".to_owned(),
                        object: rng.pick(&docs).clone(),
                    }]
                } else {
                    ops.iter()
                        .find_map(|op| match &op.action {
                            Action::Create(create) if create.object == object => {
                                Some(create.links.clone())
                            }
                            _ => None,
                        })
                        .unwrap_or_default()
                };
                Action::Create(Create {
                    object,
                    collection: DOCS.to_owned(),
                    links,
                })
            }
            7 => Action::Bump(Bump {
                collection: DOCS.to_owned(),
                version: if rng.chance(80) {
                    VERSION.to_owned()
                } else {
                    "unknown".to_owned()
                },
            }),
            _ => grant_or_revoke(&mut rng, &objects, &groups),
        };
        let author = match &action {
            Action::Create(_) if in_request => author,
            Action::Create(create) if rng.chance(85) => {
                creators.get(&create.object).cloned().unwrap_or(author)
            }
            Action::Bump(_) if rng.chance(80) => OWNER.to_owned(),
            _ => author,
        };
        if let Action::Create(create) = &action {
            creates
                .entry(create.object.clone())
                .or_default()
                .push(id.clone());
        }
        heads.retain(|head| !parents.contains(head));
        heads.push(id.clone());
        ops.push(Operation {
            id,
            author,
            parents,
            action,
        });
    }
    let mut documents = Vec::new();
    for doc in &docs {
        let creator = creators[doc].clone();
        let mut blocks: Vec<DocBlock<T>> = Vec::new();
        let first_pin: Vec<String> = ops
            .iter()
            .filter(|op| {
                op.author == creator && matches!(&op.action, Action::Create(c) if &c.object == doc)
            })
            .map(|op| op.id.clone())
            .collect();
        blocks.push(DocBlock {
            id: format!("{doc}b0"),
            author: creator.clone(),
            parents: Vec::new(),
            pin: first_pin,
            delete: false,
        });
        for b in 1..1 + rng.below(4) {
            let parent = rng.pick(&blocks).id.clone();
            let mut pin: Vec<String> = Vec::new();
            for _ in 0..1 + rng.below(2) {
                pin.push(rng.pick(&ops).id.clone());
            }
            pin.sort();
            pin.dedup();
            let author = (*rng.pick(&ACTORS[..3])).to_owned();
            blocks.push(DocBlock {
                id: format!("{doc}b{b}"),
                author: author.clone(),
                parents: vec![parent],
                pin,
                delete: rng.chance(10),
            });
        }
        documents.push(Document {
            object: doc.clone(),
            blocks,
        });
    }
    let mut objects: Vec<String> = docs.clone();
    objects.extend(groups);
    objects.push(DOCS.to_owned());
    objects.push(GROUPS.to_owned());
    Case {
        context,
        ops,
        creators,
        documents,
        objects,
    }
}

/// `ops` in another order a node could receive them in: each after its
/// parents.
fn arrival(rng: &mut Rng, ops: &[Operation<T>]) -> Vec<Operation<T>> {
    let mut left: Vec<Operation<T>> = ops.to_vec();
    let mut held: BTreeSet<String> = BTreeSet::new();
    let mut order = Vec::with_capacity(ops.len());
    while !left.is_empty() {
        let ready: Vec<usize> = (0..left.len())
            .filter(|&at| left[at].parents.iter().all(|p| held.contains(p)))
            .collect();
        let at = *rng.pick(&ready);
        let mut op = left.remove(at);
        if rng.chance(50) {
            op.parents.reverse();
        }
        held.insert(op.id.clone());
        order.push(op);
    }
    order
}

/// The oracle: every operation held so far, judged at once.
fn oracle(case: &Case, held: &[Operation<T>]) -> LogState<T> {
    let mut context = case.context.clone();
    for op in held {
        if let Action::Create(create) = &op.action {
            context.bind(create.object.clone(), case.creators[&create.object].clone());
        }
    }
    LogState::new(Log::new(held.to_vec()).expect("log"), context).expect("oracle")
}

fn creator_of(case: &Case, op: &Operation<T>) -> Option<String> {
    match &op.action {
        Action::Create(create) => case.creators.get(&create.object).cloned(),
        _ => None,
    }
}

/// The causal past of `id`, by walking parents.
fn walked(ops: &[Operation<T>], id: &str) -> BTreeSet<String> {
    let by_id: BTreeMap<&str, &Operation<T>> = ops.iter().map(|op| (op.id.as_str(), op)).collect();
    let mut past = BTreeSet::new();
    let mut pending: Vec<&str> = by_id[id].parents.iter().map(String::as_str).collect();
    while let Some(one) = pending.pop() {
        if past.insert(one.to_owned()) {
            pending.extend(by_id[one].parents.iter().map(String::as_str));
        }
    }
    past
}

fn agree(case: &Case, grown: &LogState<T>, held: &[Operation<T>], label: &str) {
    let built = oracle(case, held);
    assert_eq!(
        built.evaluation().expect("built"),
        grown.evaluation().expect("grown"),
        "{label}: evaluation"
    );
    let evaluation = built.evaluation().expect("built");
    for op in held {
        if let Action::Grant(tuple) | Action::Revoke(tuple) = &op.action {
            assert_eq!(
                grown.gives(tuple),
                evaluation.tuples.contains(tuple),
                "{label}: gives {tuple:?}"
            );
        }
        assert_eq!(
            built.valid(&op.id),
            grown.valid(&op.id),
            "{label}: valid {}",
            op.id
        );
        assert_eq!(
            built.refused(&op.id),
            grown.refused(&op.id),
            "{label}: refused {}",
            op.id
        );
        assert_eq!(
            built.is_final(&op.id),
            grown.is_final(&op.id),
            "{label}: final {}",
            op.id
        );
        assert_eq!(
            grown.log().past_of(&op.id),
            Some(walked(held, &op.id)),
            "{label}: past of {}",
            op.id
        );
    }
    for object in &case.objects {
        if object != DOCS && object != GROUPS {
            assert_eq!(
                grown.counted_owner(object).as_ref(),
                evaluation.owners.get(object),
                "{label}: owner of {object}"
            );
        }
        for actor in ACTORS {
            for permission in PERMISSIONS {
                let actor = actor.to_owned();
                assert_eq!(
                    built.holds_permission(object, &actor, permission).ok(),
                    grown.holds_permission(object, &actor, permission).ok(),
                    "{label}: {actor} {permission} on {object}"
                );
            }
        }
        assert_eq!(
            built.reaching([object]),
            grown.reaching([object]),
            "{label}: reaching {object}"
        );
        for permission in PERMISSIONS {
            assert_eq!(
                built.holders(object, permission).ok(),
                grown.holders(object, permission).ok(),
                "{label}: holders of {permission} on {object}"
            );
        }
    }
    for document in &case.documents {
        assert_eq!(
            built.judge_document(document).ok(),
            grown.judge_document(document).ok(),
            "{label}: document {}",
            document.object
        );
    }
}

fn run(seed: u64) {
    let case = case(seed);
    let mut rng = Rng(seed ^ 0x5151);
    let order = arrival(&mut rng, &case.ops);
    let empty = || LogState::new(Log::new(Vec::new()).expect("log"), case.context.clone());
    let mut grown = empty().expect("state");
    // A second node keeps a copy taken midway and catches it up later, as a
    // transaction grows a kept state by what its view holds beyond it.
    let midway = rng.below(order.len());
    let mut kept: Option<LogState<T>> = None;
    for (at, op) in order.iter().enumerate() {
        grown.add(op.clone(), creator_of(&case, op)).expect("added");
        let held = &order[..=at];
        agree(&case, &grown, held, &format!("seed {seed} after {}", op.id));
        if at == midway {
            kept = Some(grown.clone());
        }
    }
    let mut kept = kept.expect("a copy");
    for op in &order[midway + 1..] {
        kept.add(op.clone(), creator_of(&case, op))
            .expect("caught up");
    }
    agree(&case, &kept, &order, &format!("seed {seed} caught up"));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(
        std::env::var("DIFFERENTIAL_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(400)
    ))]

    #[test]
    fn a_grown_state_judges_every_operation_and_block_as_the_whole_log(seed in any::<u64>()) {
        run(seed);
    }
}

/// Long concurrent branches, merged: the compact causal pasts against a walk
/// of the parents, and the grown state against the oracle at the end.
#[test]
fn long_branches_keep_their_pasts_exact() {
    for seed in 0..40u64 {
        let mut rng = Rng(seed);
        let mut ops: Vec<Operation<T>> = vec![Operation {
            id: "root".to_owned(),
            author: OWNER.to_owned(),
            parents: Vec::new(),
            action: Action::Create(Create {
                object: "d0".to_owned(),
                collection: DOCS.to_owned(),
                links: Vec::new(),
            }),
        }];
        let branches = 2 + rng.below(4);
        let mut tips: Vec<String> = vec!["root".to_owned(); branches];
        for n in 0..300 {
            let branch = rng.below(branches);
            let mut parents = vec![tips[branch].clone()];
            if rng.chance(3) {
                parents.push(rng.pick(&tips).clone());
            }
            parents.sort();
            parents.dedup();
            let id = format!("n{n:03}");
            ops.push(Operation {
                id: id.clone(),
                author: OWNER.to_owned(),
                parents,
                action: Action::Grant(Tuple {
                    object: "d0".to_owned(),
                    relation: "reader".to_owned(),
                    subject: Subject::Actor(format!("x{}", n % 7)),
                }),
            });
            tips[branch] = id;
        }
        let order = arrival(&mut rng, &ops);
        let built = Log::new(order.clone()).expect("log");
        let mut grown = Log::new(Vec::new()).expect("log");
        for op in &order {
            grown.extend(op.clone()).expect("extended");
        }
        for op in &order {
            let walked = walked(&order, &op.id);
            assert_eq!(
                built.past_of(&op.id),
                Some(walked.clone()),
                "seed {seed} {}",
                op.id
            );
            assert_eq!(grown.past_of(&op.id), Some(walked), "seed {seed} {}", op.id);
        }
    }
}
