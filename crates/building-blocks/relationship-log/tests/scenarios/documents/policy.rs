//! The policy of `doc_tiers.als` as two revisions of this library. Its
//! relations are `writer`, `editor` and `finalizer` (`fz`, edited by the
//! document's owner only); `m1`/`m2` say which manages which under each
//! revision, `w1`/`w2` which make a writer. The collection `C` is owned by
//! `CO`; a bump by `CO` to version `V2` moves it to the second revision. In
//! a document whose create is final anyone may create it; otherwise a
//! create is admitted only by `weak_create`, through the relation `weak` on
//! the collection.

use relationship_log::{
    Collection, Context, CreateExpr, PermissionExpr, RelationRules, ResourceRules, Revision,
    FINALIZE, WRITE,
};

use super::COLLECTION;
use crate::common::T;

pub const CO: &str = "CO";
pub const DO: &str = "DO";
pub const VERSION_2: &str = "V2";
pub const RELATIONS: [&str; 3] = ["writer", "editor", "finalizer"];

/// One revision: (manager, managed) pairs and the relations that make a
/// writer.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub manages: Vec<(&'static str, &'static str)>,
    pub writers: Vec<&'static str>,
}

fn revision(rules: &Rules, tentative: bool) -> Revision {
    let mut resource = ResourceRules::default();
    for relation in RELATIONS {
        let mut relation_rules = RelationRules::actors();
        for (manager, managed) in &rules.manages {
            if *managed == relation {
                relation_rules = relation_rules.managed_by(*manager);
            }
        }
        if relation == "finalizer" {
            relation_rules = relation_rules.authority();
        }
        resource = resource.relation(relation, relation_rules);
    }
    resource = resource
        .relation("weak", RelationRules::actors())
        .relation("strong", RelationRules::actors().authority())
        .expression(
            WRITE,
            PermissionExpr::Union(
                rules
                    .writers
                    .iter()
                    .map(|w| PermissionExpr::relation(*w))
                    .collect(),
            ),
        )
        .expression(FINALIZE, PermissionExpr::relation("finalizer"));
    if tentative {
        resource = resource
            .create(CreateExpr::relation("strong"))
            .weak_create(CreateExpr::relation("weak"));
    }
    Revision::new().resource("doc", resource)
}

pub fn context(first: &Rules, second: &Rules, tentative: bool) -> Context<T> {
    Context::new(vec![
        revision(first, tentative),
        revision(second, tentative),
    ])
    .with_version(VERSION_2.to_owned(), 1)
    .expect("version")
    .with_collection(
        COLLECTION.to_owned(),
        Collection {
            owner: CO.to_owned(),
            resource: "doc".to_owned(),
            start: 0,
        },
    )
    .expect("collection")
}
