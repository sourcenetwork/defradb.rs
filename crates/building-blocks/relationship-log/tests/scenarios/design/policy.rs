//! A policy in the shape `02-policy-language.md` describes: documents with a
//! boss over admins over writers, strong and weak creators on the collection,
//! and groups whose members can be named as usersets.

use relationship_log::{Collection, Context, CreateExpr, RelationRules, ResourceRules, Revision};

use crate::common::T;

pub const OWNER: &str = "owner";
pub const DOCS: &str = "docs";
pub const GROUPS: &str = "groups";

pub struct Shape {
    pub admin_takes_groups: bool,
}

pub fn revision(shape: Shape) -> Revision {
    let admin = RelationRules::actors().managed_by("boss");
    let admin = if shape.admin_takes_groups {
        admin.userset("group", "member")
    } else {
        admin
    };
    let doc = ResourceRules::default()
        .relation("boss", RelationRules::actors())
        .relation("admin", admin)
        .relation(
            "writer",
            RelationRules::actors()
                .managed_by("admin")
                .userset("group", "member"),
        )
        .relation(
            "creator",
            RelationRules::actors().authority().userset("group", "crew"),
        )
        .relation("weak", RelationRules::actors())
        .create(CreateExpr::relation("creator"))
        .weak_create(CreateExpr::relation("weak"));
    let group = ResourceRules::default()
        .relation("admin", RelationRules::actors())
        .relation(
            "member",
            RelationRules::actors()
                .managed_by("admin")
                .userset("group", "member"),
        )
        .relation("crew", RelationRules::actors());
    Revision::new()
        .resource("doc", doc)
        .resource("group", group)
}

pub fn standard() -> Revision {
    revision(Shape {
        admin_takes_groups: true,
    })
}

pub fn context_with(revisions: Vec<Revision>, versions: &[(&str, usize)]) -> Context<T> {
    let mut context = Context::new(revisions);
    for (version, at) in versions {
        context = context
            .with_version((*version).to_owned(), *at)
            .expect("version");
    }
    for (id, resource) in [(DOCS, "doc"), (GROUPS, "group")] {
        context = context
            .with_collection(
                id.to_owned(),
                Collection {
                    owner: OWNER.to_owned(),
                    resource: resource.to_owned(),
                    start: 0,
                },
            )
            .expect("collection");
    }
    context
}

pub fn context() -> Context<T> {
    context_with(vec![standard()], &[])
}
