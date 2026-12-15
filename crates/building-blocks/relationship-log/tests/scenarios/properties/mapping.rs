//! A model log as the library's input.

use relationship_log::{Context, Operation};

use super::generate::{Generated, Shape};
use super::spec::{Act, Kind};
use crate::common::model::{context, VERSION_2};
use crate::common::{bump, grant, linked_create, revoke, tuple, T};

pub fn op_id(at: usize) -> String {
    format!("X{at:02}")
}

fn obj(at: usize) -> String {
    format!("O{at}")
}

fn actor(at: usize) -> String {
    format!("A{at}")
}

fn kind(kind: Kind) -> &'static str {
    match kind {
        Kind::Own => "Own",
        Kind::Cr => "Cr",
        Kind::SCr => "SCr",
        Kind::Mg => "Mg",
        Kind::Wr => "Wr",
    }
}

pub fn library_context(generated: &Generated) -> Context<T> {
    let model = &generated.model;
    let roots: Vec<(String, String, &str)> = generated
        .shapes
        .iter()
        .enumerate()
        .filter_map(|(at, shape)| {
            let resource = match (*shape)? {
                Shape::Direct => "direct",
                Shape::Linked(1) => "linked",
                Shape::Linked(_) => "linked2",
            };
            Some((obj(at), actor(model.objs[at].creator), resource))
        })
        .collect();
    let roots: Vec<(&str, &str, &str)> = roots
        .iter()
        .map(|(id, owner, resource)| (id.as_str(), owner.as_str(), *resource))
        .collect();
    context(model.m[0], model.m[1], &roots)
}

pub fn library_ops(generated: &Generated) -> Vec<Operation<T>> {
    let model = &generated.model;
    model
        .ops
        .iter()
        .enumerate()
        .map(|(at, op)| {
            let id = op_id(at);
            let parents: Vec<String> = op.parents.iter().map(|&p| op_id(p)).collect();
            let parents: Vec<&str> = parents.iter().map(String::as_str).collect();
            let author = actor(op.author);
            match op.act {
                Act::Grant {
                    obj: o,
                    kind: Kind::Own,
                    ..
                } => {
                    let object = &model.objs[o];
                    let mut links: Vec<(&str, String)> = Vec::new();
                    if let Some(p) = object.parent.filter(|&p| model.objs[p].parent.is_some()) {
                        links.push(("p1", obj(p)));
                    }
                    if let Some(p) = object.parent2 {
                        links.push(("p2", obj(p)));
                    }
                    let links: Vec<(&str, &str)> =
                        links.iter().map(|(r, o)| (*r, o.as_str())).collect();
                    linked_create(&id, &author, &parents, &obj(o), &obj(object.home), &links)
                }
                Act::Grant {
                    obj: o,
                    kind: k,
                    subj,
                } => grant(
                    &id,
                    &author,
                    &parents,
                    tuple(&obj(o), kind(k), &actor(subj)),
                ),
                Act::Revoke {
                    obj: o,
                    kind: k,
                    subj,
                } => revoke(
                    &id,
                    &author,
                    &parents,
                    tuple(&obj(o), kind(k), &actor(subj)),
                ),
                Act::Bump { on } => bump(&id, &author, &parents, &obj(on), VERSION_2),
            }
        })
        .collect()
}
