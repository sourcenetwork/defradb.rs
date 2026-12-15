//! The policy of `tiers.als`, `linked_create.als` and `linked_create_and.als`
//! as revisions of this library.
//!
//! The models have five kinds: `Own` (a create), `Cr` (weak create), `SCr`
//! (strong create), `Mg` (manager) and `Wr` (writer), on every object. Two
//! revisions differ in whether managers manage writers (`Mg -> Wr`) and
//! whether `Cr` lets its holder create (`Cr -> Own`).
//!
//! A model's object has a parent: the object its create is judged against.
//! Here that is the collection (resource `direct`: `create` reads `SCr` on
//! it) or one or two linked documents (`linked`, `linked2`: `create` is an
//! arrow to the permission `strong`, which reads `SCr` there, and through
//! both with an intersection). A model's create is authorized through every
//! parent by `SCr`, or by `Cr` where the revision allows it; `weak_create`
//! adds the `Cr` path, so `create` or `weak_create` admits exactly what the
//! model's `createOk` admits. `mixed` and `mixed2` hold both kinds of
//! document in one collection, as some instances do: they are faithful while
//! no linked document's creator holds `SCr` or `Cr` on the collection.

use relationship_log::{Collection, Context, CreateExpr, RelationRules, ResourceRules, Revision};

use super::T;

#[derive(Clone, Copy, Debug, Default)]
pub struct Flags {
    pub mg_wr: bool,
    pub cr_own: bool,
}

pub const NONE: Flags = Flags {
    mg_wr: false,
    cr_own: false,
};

pub const VERSION_2: &str = "r2";

fn direct_create() -> CreateExpr {
    CreateExpr::relation("SCr")
}

fn direct_weak() -> CreateExpr {
    CreateExpr::relation("Cr")
}

fn linked_create(links: &[&str]) -> CreateExpr {
    let terms = links
        .iter()
        .map(|link| CreateExpr::arrow(*link, "strong"))
        .collect();
    CreateExpr::Intersection(terms)
}

fn linked_weak(links: &[&str]) -> CreateExpr {
    let terms = links
        .iter()
        .map(|link| {
            CreateExpr::Union(vec![
                CreateExpr::arrow(*link, "strong"),
                CreateExpr::arrow(*link, "weak"),
            ])
        })
        .collect();
    CreateExpr::Intersection(terms)
}

fn resource(flags: Flags, create: CreateExpr, weak: CreateExpr) -> ResourceRules {
    let writer = if flags.mg_wr {
        RelationRules::actors().managed_by("Mg")
    } else {
        RelationRules::actors()
    };
    let rules = ResourceRules::default()
        .relation("Mg", RelationRules::actors())
        .relation("Wr", writer)
        .relation("SCr", RelationRules::actors().authority())
        .relation("Cr", RelationRules::actors())
        .permission("strong", ["SCr"])
        .permission("weak", ["Cr"])
        .create(create);
    if flags.cr_own {
        rules.weak_create(weak)
    } else {
        rules
    }
}

pub fn revision(flags: Flags) -> Revision {
    let one = ["p1"];
    let two = ["p1", "p2"];
    Revision::new()
        .resource("direct", resource(flags, direct_create(), direct_weak()))
        .resource(
            "linked",
            resource(flags, linked_create(&one), linked_weak(&one)),
        )
        .resource(
            "linked2",
            resource(flags, linked_create(&two), linked_weak(&two)),
        )
        .resource(
            "mixed",
            resource(
                flags,
                CreateExpr::Union(vec![direct_create(), linked_create(&one)]),
                CreateExpr::Union(vec![direct_weak(), linked_weak(&one)]),
            ),
        )
        .resource(
            "mixed2",
            resource(
                flags,
                CreateExpr::Union(vec![direct_create(), linked_create(&two)]),
                CreateExpr::Union(vec![direct_weak(), linked_weak(&two)]),
            ),
        )
}

/// The two revisions of a model, a bump naming the second, and the
/// collections as (ID, owner, resource).
pub fn context(m1: Flags, m2: Flags, collections: &[(&str, &str, &str)]) -> Context<T> {
    let mut context = Context::new(vec![revision(m1), revision(m2)])
        .with_version(VERSION_2.to_owned(), 1)
        .expect("version");
    for (id, owner, resource) in collections {
        context = context
            .with_collection(
                (*id).to_owned(),
                Collection {
                    owner: (*owner).to_owned(),
                    resource: (*resource).to_owned(),
                    start: 0,
                },
            )
            .expect("collection");
    }
    context
}
