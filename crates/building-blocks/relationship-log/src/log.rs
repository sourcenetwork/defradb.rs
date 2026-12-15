use std::collections::BTreeSet;

use rapidhash::{HashMapExt as _, RapidHashMap};

use crate::bitset::BitSet;
use crate::{Action, Create, Domain, Error, Operation, Result, Tuple};

/// A set of operations, causally closed, indexed for evaluation.
///
/// Operations are numbered in the order of their IDs, so nothing derived from
/// a log depends on the order they were given in.
#[derive(Clone, Debug)]
pub struct Log<D>
where
    D: Domain,
{
    ops: Vec<Operation<D>>,
    index: RapidHashMap<D::OpId, usize>,
    past: Vec<BitSet>,
    topo: Vec<usize>,
    grants: RapidHashMap<D::Object, RapidHashMap<String, Vec<usize>>>,
    revokes: RapidHashMap<Tuple<D>, Vec<usize>>,
    creates: RapidHashMap<D::Object, Vec<usize>>,
    bumps: RapidHashMap<D::Object, Vec<usize>>,
}

impl<D> Log<D>
where
    D: Domain,
{
    /// Indexes `ops`. Every parent must be among them, and no operation may be
    /// its own ancestor. Creates of one object that disagree are not an input
    /// fault: the ones its binding does not admit are refused when judged.
    pub fn new<I>(ops: I) -> Result<Self>
    where
        I: IntoIterator<Item = Operation<D>>,
    {
        let mut ops: Vec<Operation<D>> = ops.into_iter().collect();
        ops.sort_by(|a, b| a.id.cmp(&b.id));
        let mut index = RapidHashMap::with_capacity(ops.len());
        for (at, op) in ops.iter().enumerate() {
            if index.insert(op.id.clone(), at).is_some() {
                return Err(Error::DuplicateOperation(format!("{:?}", op.id)));
            }
        }
        let parents = parent_indices(&ops, &index)?;
        let topo = topological(&ops, &parents)?;
        let mut past: Vec<BitSet> = (0..ops.len()).map(|_| BitSet::new(ops.len())).collect();
        for &at in &topo {
            let mut mine = BitSet::new(ops.len());
            for &parent in &parents[at] {
                mine.insert(parent);
                mine.union_with(&past[parent]);
            }
            past[at] = mine;
        }
        let mut log = Self {
            ops,
            index,
            past,
            topo,
            grants: RapidHashMap::new(),
            revokes: RapidHashMap::new(),
            creates: RapidHashMap::new(),
            bumps: RapidHashMap::new(),
        };
        log.build_indexes();
        Ok(log)
    }

    /// Take in one more operation, whose parents the log holds, numbered
    /// after every operation it holds. Nothing derived from the log depends
    /// on the numbering, so a log grown one operation at a time judges as one
    /// built from the same operations at once.
    pub fn extend(&mut self, op: Operation<D>) -> Result<usize> {
        if self.index.contains_key(&op.id) {
            return Err(Error::DuplicateOperation(format!("{:?}", op.id)));
        }
        let at = self.ops.len();
        let mut mine = BitSet::new(at + 1);
        for parent in &op.parents {
            let parent = self
                .index
                .get(parent)
                .copied()
                .ok_or_else(|| Error::MissingParent {
                    op: format!("{:?}", op.id),
                    parent: format!("{parent:?}"),
                })?;
            mine.insert(parent);
            mine.union_with(&self.past[parent]);
        }
        self.index.insert(op.id.clone(), at);
        self.ops.push(op);
        self.past.push(mine);
        self.topo.push(at);
        self.index_op(at);
        Ok(at)
    }

    fn build_indexes(&mut self) {
        for at in 0..self.ops.len() {
            self.index_op(at);
        }
    }

    fn index_op(&mut self, at: usize) {
        let op = &self.ops[at];
        {
            match &op.action {
                Action::Grant(tuple) => self
                    .grants
                    .entry(tuple.object.clone())
                    .or_default()
                    .entry(tuple.relation.clone())
                    .or_default()
                    .push(at),
                Action::Revoke(tuple) => self.revokes.entry(tuple.clone()).or_default().push(at),
                Action::Create(create) => self
                    .creates
                    .entry(create.object.clone())
                    .or_default()
                    .push(at),
                Action::Bump(bump) => self
                    .bumps
                    .entry(bump.collection.clone())
                    .or_default()
                    .push(at),
            }
        }
    }

    /// Every operation in the causal past of `at`, and `at`.
    pub(crate) fn closure(&self, at: usize) -> BitSet {
        let mut mine = self.past[at].clone();
        mine.insert(at);
        mine
    }

    pub fn len(&self) -> usize {
        self.ops.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ops.is_empty()
    }

    pub fn operations(&self) -> &[Operation<D>] {
        &self.ops
    }

    pub(crate) fn op(&self, at: usize) -> &Operation<D> {
        &self.ops[at]
    }

    pub(crate) fn position(&self, id: &D::OpId) -> Option<usize> {
        self.index.get(id).copied()
    }

    /// Whether `earlier` is in the causal past of `later`.
    pub(crate) fn precedes(&self, earlier: usize, later: usize) -> bool {
        self.past[later].contains(earlier)
    }

    pub(crate) fn past(&self, at: usize) -> &BitSet {
        &self.past[at]
    }

    /// Every operation, each after its parents.
    pub(crate) fn topological(&self) -> &[usize] {
        &self.topo
    }

    pub(crate) fn create(&self, at: usize) -> Option<&Create<D>> {
        match &self.ops[at].action {
            Action::Create(create) => Some(create),
            _ => None,
        }
    }

    pub(crate) fn grants_on(&self, object: &D::Object, relation: &str) -> &[usize] {
        self.grants
            .get(object)
            .and_then(|relations| relations.get(relation))
            .map_or(&[], Vec::as_slice)
    }

    pub(crate) fn revokes_of(&self, tuple: &Tuple<D>) -> &[usize] {
        self.revokes.get(tuple).map_or(&[], Vec::as_slice)
    }

    pub(crate) fn creates_of(&self, object: &D::Object) -> &[usize] {
        self.creates.get(object).map_or(&[], Vec::as_slice)
    }

    /// Every object some operation creates, with its creates in ID order.
    pub(crate) fn created(&self) -> impl Iterator<Item = (&D::Object, &[usize])> {
        self.creates
            .iter()
            .map(|(object, creates)| (object, creates.as_slice()))
    }

    pub(crate) fn bumps_of(&self, collection: &D::Object) -> &[usize] {
        self.bumps.get(collection).map_or(&[], Vec::as_slice)
    }
}

fn parent_indices<D>(
    ops: &[Operation<D>],
    index: &RapidHashMap<D::OpId, usize>,
) -> Result<Vec<Vec<usize>>>
where
    D: Domain,
{
    ops.iter()
        .map(|op| {
            let mut parents = op
                .parents
                .iter()
                .map(|parent| {
                    index
                        .get(parent)
                        .copied()
                        .ok_or_else(|| Error::MissingParent {
                            op: format!("{:?}", op.id),
                            parent: format!("{parent:?}"),
                        })
                })
                .collect::<Result<Vec<usize>>>()?;
            parents.sort_unstable();
            parents.dedup();
            Ok(parents)
        })
        .collect()
}

/// Kahn's algorithm, always taking the lowest ready index.
fn topological<D>(ops: &[Operation<D>], parents: &[Vec<usize>]) -> Result<Vec<usize>>
where
    D: Domain,
{
    let mut waiting: Vec<usize> = parents.iter().map(Vec::len).collect();
    let mut children: Vec<Vec<usize>> = vec![Vec::new(); ops.len()];
    for (child, mine) in parents.iter().enumerate() {
        for &parent in mine {
            children[parent].push(child);
        }
    }
    let mut ready: BTreeSet<usize> = (0..ops.len()).filter(|&at| waiting[at] == 0).collect();
    let mut order = Vec::with_capacity(ops.len());
    while let Some(at) = ready.pop_first() {
        order.push(at);
        for &child in &children[at] {
            waiting[child] -= 1;
            if waiting[child] == 0 {
                ready.insert(child);
            }
        }
    }
    match (0..ops.len()).find(|&at| waiting[at] > 0) {
        Some(stuck) => Err(Error::Cycle(format!("{:?}", ops[stuck].id))),
        None => Ok(order),
    }
}
