//! Random logs that satisfy the facts of the models: one create per object,
//! by its creator; no revocation of ownership; a revocation has seen a grant
//! of its tuple. Each collection holds either documents created under it or
//! documents created through one or two links, the shapes the library's
//! policy expresses per resource (see `common::model`).

use super::spec::{Act, Kind, Model, Obj, Op};
use crate::common::model::Flags;

pub const ACTORS: usize = 3;

/// A small deterministic generator, so a failing seed reproduces.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9e37_79b9_7f4a_7c15)
    }

    pub fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shape {
    Direct,
    Linked(usize),
}

#[derive(Clone, Copy, Debug)]
pub struct Limits {
    pub roots: usize,
    pub max_ops: usize,
    pub bumps: bool,
}

pub struct Generated {
    pub model: Model,
    pub shapes: Vec<Option<Shape>>,
}

pub fn generate(seed: u64, limits: Limits) -> Generated {
    let mut rng = Rng::new(seed);
    let roots = if limits.roots > 1 && rng.chance(75) {
        2
    } else {
        1
    };
    let mut shapes: Vec<Option<Shape>> = vec![Some(Shape::Direct)];
    if roots == 2 {
        let second = [
            Shape::Direct,
            Shape::Linked(1),
            Shape::Linked(2),
            Shape::Linked(2),
        ];
        shapes.push(Some(second[rng.below(second.len())]));
    }
    let mut objs: Vec<Obj> = (0..roots)
        .map(|at| Obj {
            parent: None,
            parent2: None,
            creator: rng.below(ACTORS),
            home: at,
        })
        .collect();
    let (direct, linked) = match shapes.get(1).copied().flatten() {
        Some(Shape::Linked(links)) => (links + rng.below(2), 1 + rng.below(2)),
        Some(Shape::Direct) => (1 + rng.below(3), 0),
        None => (1 + rng.below(3), 0),
    };
    for _ in 0..direct {
        let home = if roots == 2 && shapes[1] == Some(Shape::Direct) {
            rng.below(2)
        } else {
            0
        };
        objs.push(Obj {
            parent: Some(home),
            parent2: None,
            creator: rng.below(ACTORS),
            home,
        });
        shapes.push(None);
    }
    for _ in 0..linked {
        let Some(Shape::Linked(links)) = shapes[1] else {
            unreachable!("linked documents need a linked collection");
        };
        let earlier: Vec<usize> = (roots..objs.len()).collect();
        let first = earlier[rng.below(earlier.len())];
        let second = (links == 2).then(|| {
            let others: Vec<usize> = earlier.iter().copied().filter(|&o| o != first).collect();
            others[rng.below(others.len())]
        });
        objs.push(Obj {
            parent: Some(first),
            parent2: second,
            creator: rng.below(ACTORS),
            home: 1,
        });
        shapes.push(None);
    }
    let m = [flags(&mut rng), flags(&mut rng)];
    let ops = operations(&mut rng, &objs, limits);
    Generated {
        model: Model { objs, ops, m },
        shapes,
    }
}

fn flags(rng: &mut Rng) -> Flags {
    Flags {
        mg_wr: rng.chance(60),
        cr_own: rng.chance(60),
    }
}

struct Builder<'o> {
    objs: &'o [Obj],
    ops: Vec<Op>,
    created: Vec<Option<usize>>,
    max: usize,
}

impl Builder<'_> {
    fn room(&self) -> bool {
        self.ops.len() < self.max
    }

    fn push(&mut self, rng: &mut Rng, author: usize, act: Act, required: &[usize]) -> usize {
        let mut parents: Vec<usize> = (0..self.ops.len()).filter(|_| rng.chance(30)).collect();
        parents.extend_from_slice(required);
        parents.sort_unstable();
        parents.dedup();
        self.ops.push(Op {
            author,
            parents,
            act,
        });
        self.ops.len() - 1
    }

    /// The object's create, as a parent, most of the time.
    fn seen_create(&self, rng: &mut Rng, obj: usize) -> Vec<usize> {
        match self.created[obj] {
            Some(c) if rng.chance(85) => vec![c],
            _ => Vec::new(),
        }
    }

    fn grant(&mut self, rng: &mut Rng, obj: usize, kind: Kind, subj: usize) -> usize {
        let required = self.seen_create(rng, obj);
        let author = self.objs[obj].creator;
        self.push(rng, author, Act::Grant { obj, kind, subj }, &required)
    }

    fn create(&mut self, rng: &mut Rng, obj: usize) {
        let creator = self.objs[obj].creator;
        let mut required = Vec::new();
        let links: Vec<usize> = self.objs[obj]
            .parent
            .into_iter()
            .chain(self.objs[obj].parent2)
            .collect();
        for link in links {
            if self.objs[link].parent.is_some() && self.created[link].is_none() && rng.chance(80) {
                self.create(rng, link);
            }
            if !self.room() {
                return;
            }
            if self.objs[link].creator == creator && rng.chance(60) {
                required.extend(self.seen_create(rng, link));
                continue;
            }
            let kind = if rng.chance(55) { Kind::SCr } else { Kind::Cr };
            required.push(self.grant(rng, link, kind, creator));
        }
        if self.room() {
            let at = self.push(
                rng,
                creator,
                Act::Grant {
                    obj,
                    kind: Kind::Own,
                    subj: creator,
                },
                &required,
            );
            self.created[obj] = Some(at);
        }
    }

    fn managed_write(&mut self, rng: &mut Rng) {
        let obj = rng.below(self.objs.len());
        let manager = rng.below(ACTORS);
        let given = self.grant(rng, obj, Kind::Mg, manager);
        if self.room() {
            let subj = rng.below(ACTORS);
            self.push(
                rng,
                manager,
                Act::Grant {
                    obj,
                    kind: Kind::Wr,
                    subj,
                },
                &[given],
            );
        }
    }

    fn revoke(&mut self, rng: &mut Rng) {
        let grants: Vec<usize> = (0..self.ops.len())
            .filter(|&g| matches!(self.ops[g].act, Act::Grant { kind, .. } if kind != Kind::Own))
            .collect();
        if grants.is_empty() {
            return;
        }
        let g = grants[rng.below(grants.len())];
        let Act::Grant { obj, kind, subj } = self.ops[g].act else {
            unreachable!("a grant");
        };
        let managers: Vec<usize> = (0..self.ops.len())
            .filter_map(|m| match self.ops[m].act {
                Act::Grant {
                    obj: o,
                    kind: Kind::Mg,
                    subj: holder,
                } if o == obj => Some(holder),
                _ => None,
            })
            .collect();
        let author = if kind == Kind::Wr && !managers.is_empty() && rng.chance(40) {
            managers[rng.below(managers.len())]
        } else if rng.chance(85) {
            self.objs[obj].creator
        } else {
            rng.below(ACTORS)
        };
        self.push(rng, author, Act::Revoke { obj, kind, subj }, &[g]);
    }

    fn bump(&mut self, rng: &mut Rng) {
        let roots: Vec<usize> = (0..self.objs.len())
            .filter(|&o| self.objs[o].parent.is_none())
            .collect();
        let on = if rng.chance(90) {
            roots[rng.below(roots.len())]
        } else {
            rng.below(self.objs.len())
        };
        let author = if rng.chance(85) {
            self.objs[on].creator
        } else {
            rng.below(ACTORS)
        };
        self.push(rng, author, Act::Bump { on }, &[]);
    }

    fn noise(&mut self, rng: &mut Rng) {
        let obj = rng.below(self.objs.len());
        let kind = [Kind::Cr, Kind::SCr, Kind::Mg, Kind::Wr][rng.below(4)];
        let subj = rng.below(ACTORS);
        let author = rng.below(ACTORS);
        self.push(rng, author, Act::Grant { obj, kind, subj }, &[]);
    }
}

fn operations(rng: &mut Rng, objs: &[Obj], limits: Limits) -> Vec<Op> {
    let mut builder = Builder {
        objs,
        ops: Vec::new(),
        created: vec![None; objs.len()],
        max: limits.max_ops - rng.below(limits.max_ops.min(5)),
    };
    while builder.room() {
        let uncreated: Vec<usize> = (0..objs.len())
            .filter(|&o| objs[o].parent.is_some() && builder.created[o].is_none())
            .collect();
        let roll = rng.below(100);
        if (roll < 30 || builder.ops.is_empty()) && !uncreated.is_empty() {
            let obj = uncreated[rng.below(uncreated.len())];
            builder.create(rng, obj);
        } else if roll < 48 {
            builder.managed_write(rng);
        } else if roll < 72 {
            builder.revoke(rng);
        } else if roll < 84 && limits.bumps {
            builder.bump(rng);
        } else if roll < 92 {
            let obj = rng.below(objs.len());
            let kind = [Kind::Cr, Kind::SCr, Kind::Mg, Kind::Wr][rng.below(4)];
            let subj = rng.below(ACTORS);
            builder.grant(rng, obj, kind, subj);
        } else {
            builder.noise(rng);
        }
    }
    builder.ops
}
