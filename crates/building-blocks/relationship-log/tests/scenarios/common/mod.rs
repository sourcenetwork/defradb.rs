pub mod model;

use std::collections::BTreeSet;

use relationship_log::{
    Action, Bump, Context, Create, Domain, Evaluation, Evaluator, Link, Log, Operation, Subject,
    Tuple,
};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct T;

impl Domain for T {
    type OpId = String;
    type Actor = String;
    type Object = String;
    type Version = String;
    type BlockId = String;
}

fn op(id: &str, author: &str, parents: &[&str], action: Action<T>) -> Operation<T> {
    Operation {
        id: id.to_owned(),
        author: author.to_owned(),
        parents: parents.iter().map(|p| (*p).to_owned()).collect(),
        action,
    }
}

pub fn tuple(object: &str, relation: &str, actor: &str) -> Tuple<T> {
    Tuple {
        object: object.to_owned(),
        relation: relation.to_owned(),
        subject: Subject::Actor(actor.to_owned()),
    }
}

pub fn userset_tuple(object: &str, relation: &str, group: &str, member: &str) -> Tuple<T> {
    Tuple {
        object: object.to_owned(),
        relation: relation.to_owned(),
        subject: Subject::Userset {
            object: group.to_owned(),
            relation: member.to_owned(),
        },
    }
}

pub fn grant(id: &str, author: &str, parents: &[&str], tuple: Tuple<T>) -> Operation<T> {
    op(id, author, parents, Action::Grant(tuple))
}

pub fn revoke(id: &str, author: &str, parents: &[&str], tuple: Tuple<T>) -> Operation<T> {
    op(id, author, parents, Action::Revoke(tuple))
}

pub fn create(
    id: &str,
    author: &str,
    parents: &[&str],
    object: &str,
    collection: &str,
) -> Operation<T> {
    linked_create(id, author, parents, object, collection, &[])
}

pub fn linked_create(
    id: &str,
    author: &str,
    parents: &[&str],
    object: &str,
    collection: &str,
    links: &[(&str, &str)],
) -> Operation<T> {
    let links = links
        .iter()
        .map(|(relation, object)| Link {
            relation: (*relation).to_owned(),
            object: (*object).to_owned(),
        })
        .collect();
    op(
        id,
        author,
        parents,
        Action::Create(Create {
            object: object.to_owned(),
            collection: collection.to_owned(),
            links,
        }),
    )
}

pub fn bump(
    id: &str,
    author: &str,
    parents: &[&str],
    collection: &str,
    version: &str,
) -> Operation<T> {
    op(
        id,
        author,
        parents,
        Action::Bump(Bump {
            collection: collection.to_owned(),
            version: version.to_owned(),
        }),
    )
}

pub fn ids(list: &[&str]) -> BTreeSet<String> {
    list.iter().map(|id| (*id).to_owned()).collect()
}

pub fn tuples(list: Vec<Tuple<T>>) -> BTreeSet<Tuple<T>> {
    list.into_iter().collect()
}

/// The whole log's evaluation, after checking that every order of the input
/// gives the same one.
pub fn evaluate(ops: &[Operation<T>], context: &Context<T>) -> Evaluation<T> {
    let log = Log::new(ops.to_vec()).expect("log");
    let evaluation = Evaluator::new(&log, context)
        .expect("evaluator")
        .whole()
        .expect("evaluation");
    for shift in 1..ops.len().max(1) {
        let mut reordered = ops.to_vec();
        reordered.rotate_left(shift);
        reordered.reverse();
        for one in &mut reordered {
            one.parents.reverse();
        }
        let log = Log::new(reordered).expect("log");
        let again = Evaluator::new(&log, context)
            .expect("evaluator")
            .whole()
            .expect("evaluation");
        assert_eq!(again, evaluation, "the evaluation depends on input order");
    }
    evaluation
}

pub fn view(ops: &[Operation<T>], context: &Context<T>, heads: &[&str]) -> Evaluation<T> {
    let log = Log::new(ops.to_vec()).expect("log");
    let heads: Vec<String> = heads.iter().map(|h| (*h).to_owned()).collect();
    Evaluator::new(&log, context)
        .expect("evaluator")
        .view(&heads)
        .expect("view")
}

pub struct Expect<'e> {
    pub valid: &'e [&'e str],
    pub finals: &'e [&'e str],
    pub refused: &'e [&'e str],
    pub tuples: Vec<Tuple<T>>,
}

pub fn check(evaluation: &Evaluation<T>, expect: Expect<'_>) {
    assert_eq!(evaluation.valid, ids(expect.valid), "valid");
    assert_eq!(evaluation.finals, ids(expect.finals), "final");
    assert_eq!(evaluation.refused, ids(expect.refused), "refused");
    assert_eq!(evaluation.tuples, tuples(expect.tuples), "tuples");
}
