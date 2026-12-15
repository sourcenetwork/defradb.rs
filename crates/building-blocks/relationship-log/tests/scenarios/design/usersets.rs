//! Membership through usersets, the condition on granting an authority
//! relation to one, and a policy that is not a hierarchy.

use relationship_log::{
    Collection, Context, Error, Evaluator, Log, RelationRules, ResourceRules, Revision,
};

use super::policy::{context, context_with, revision, standard, Shape, DOCS, GROUPS, OWNER};
use crate::common::{
    bump, check, create, evaluate, grant, revoke, tuple, userset_tuple, Expect, T,
};

#[test]
fn a_member_manages_through_a_userset_until_removed_unseen() {
    let ops = [
        create("CG", "x", &[], "G", GROUPS),
        grant("M1", "x", &["CG"], tuple("G", "member", "u")),
        grant(
            "A1",
            OWNER,
            &["CG"],
            userset_tuple(DOCS, "admin", "G", "member"),
        ),
        grant("W1", "u", &["A1", "M1"], tuple(DOCS, "writer", "w1")),
        revoke("RM", "x", &["M1"], tuple("G", "member", "u")),
        grant("W2", "u", &["A1", "RM"], tuple(DOCS, "writer", "w2")),
    ];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: &["A1", "CG", "M1", "RM"],
            finals: &["A1", "CG", "M1", "RM"],
            refused: &["W2"],
            tuples: vec![userset_tuple(DOCS, "admin", "G", "member")],
        },
    );
}

/// A userset link is followed only if the revision in force for the relying
/// operation accepts it.
#[test]
fn a_userset_is_followed_only_under_a_revision_that_accepts_it() {
    let narrow = revision(Shape {
        admin_takes_groups: false,
    });
    let ctx = context_with(vec![standard(), narrow], &[("v2", 1)]);
    let ops = [
        create("CG", "x", &[], "G", GROUPS),
        grant("M1", "x", &["CG"], tuple("G", "member", "u")),
        grant(
            "A1",
            OWNER,
            &["CG"],
            userset_tuple(DOCS, "admin", "G", "member"),
        ),
        grant("W1", "u", &["A1", "M1"], tuple(DOCS, "writer", "w1")),
        bump("B", OWNER, &["W1"], DOCS, "v2"),
        grant("W2", "u", &["B"], tuple(DOCS, "writer", "w2")),
    ];
    check(
        &evaluate(&ops, &ctx),
        Expect {
            valid: &["A1", "B", "CG", "M1", "W1"],
            finals: &["A1", "B", "CG", "M1"],
            refused: &["W2"],
            tuples: vec![
                tuple("G", "member", "u"),
                userset_tuple(DOCS, "admin", "G", "member"),
                tuple(DOCS, "writer", "w1"),
            ],
        },
    );
}

/// Constraint 3: an authority relation granted to a userset must name an
/// object of the same owner whose create is final. A strong create through
/// such a group is final.
#[test]
fn an_authority_relation_goes_only_to_a_group_of_the_same_owner() {
    let ops = [
        create("CX", "x", &[], "X", GROUPS),
        grant(
            "BAD",
            OWNER,
            &["CX"],
            userset_tuple(DOCS, "creator", "X", "crew"),
        ),
        create("CH", OWNER, &[], "H", GROUPS),
        grant("K", OWNER, &["CH"], tuple("H", "crew", "u")),
        grant(
            "OK",
            OWNER,
            &["CH"],
            userset_tuple(DOCS, "creator", "H", "crew"),
        ),
        create("CD", "u", &["OK", "K"], "D", DOCS),
    ];
    let good = &["CD", "CH", "CX", "K", "OK"];
    check(
        &evaluate(&ops, &context()),
        Expect {
            valid: good,
            finals: good,
            refused: &["BAD"],
            tuples: vec![
                tuple("H", "crew", "u"),
                userset_tuple(DOCS, "creator", "H", "crew"),
            ],
        },
    );
}

fn club_context() -> Context<T> {
    let club = ResourceRules::default()
        .relation("member", RelationRules::actors().managed_by("admin"))
        .relation("admin", RelationRules::actors().userset("club", "member"));
    Context::new(vec![Revision::new().resource("club", club)])
        .with_collection(
            "K".to_owned(),
            Collection {
                owner: OWNER.to_owned(),
                resource: "club".to_owned(),
                start: 0,
            },
        )
        .expect("collection")
}

/// Constraint 1's smallest breach: admins are the members, and admins manage
/// members. Two members revoking each other have no single answer, and the
/// library says so instead of picking one.
#[test]
fn a_policy_that_is_not_a_hierarchy_is_reported() {
    let ops = [
        grant("M1", OWNER, &[], tuple("K", "member", "u1")),
        grant("M2", OWNER, &[], tuple("K", "member", "u2")),
        grant("A", OWNER, &[], userset_tuple("K", "admin", "K", "member")),
        revoke("R1", "u1", &["M1", "M2", "A"], tuple("K", "member", "u2")),
        revoke("R2", "u2", &["M1", "M2", "A"], tuple("K", "member", "u1")),
    ];
    let ctx = club_context();
    let log = Log::new(ops).expect("log");
    let result = Evaluator::new(&log, &ctx).and_then(|evaluator| evaluator.whole());
    assert!(matches!(result, Err(Error::NotHierarchical(_))));
}

/// A userset of `owner` holds the object's owner: the owner of a group that
/// a document's admins accept as `group#owner` manages the document's
/// writers, and nobody else does through it.
#[test]
fn a_userset_of_owner_holds_the_objects_owner() {
    let revision = Revision::new()
        .resource(
            "doc",
            ResourceRules::default()
                .relation("admin", RelationRules::actors().userset("group", "owner"))
                .relation("writer", RelationRules::actors().managed_by("admin")),
        )
        .resource("group", ResourceRules::default());
    let mut context = Context::new(vec![revision]);
    for (id, resource) in [("docs", "doc"), ("groups", "group")] {
        context = context
            .with_collection(
                id.to_owned(),
                Collection {
                    owner: "root".to_owned(),
                    resource: resource.to_owned(),
                    start: 0,
                },
            )
            .unwrap();
    }
    let ops = [
        create("CG", "u", &[], "G", "groups"),
        create("CD", "o", &[], "D", "docs"),
        grant(
            "A",
            "o",
            &["CD", "CG"],
            userset_tuple("D", "admin", "G", "owner"),
        ),
        grant("W", "u", &["A"], tuple("D", "writer", "w")),
        grant("X", "v", &["A"], tuple("D", "writer", "x")),
    ];
    check(
        &evaluate(&ops, &context),
        Expect {
            valid: &["A", "CD", "CG", "W"],
            finals: &["A", "CD", "CG"],
            refused: &["X"],
            tuples: vec![
                userset_tuple("D", "admin", "G", "owner"),
                tuple("D", "writer", "w"),
            ],
        },
    );
}

/// With `*` named as everyone, a grant to it gives the relation to every
/// actor: anyone manages what a relation granted to `*` manages.
#[test]
fn a_grant_to_everyone_holds_for_every_actor() {
    let ops = [
        create("C", "u", &[], "G", GROUPS),
        grant("A", "u", &["C"], tuple("G", "admin", "*")),
        grant("W", "v", &["A"], tuple("G", "member", "w")),
    ];
    let everyone = context().with_everyone("*".to_owned());
    check(
        &evaluate(&ops, &everyone),
        Expect {
            valid: &["A", "C", "W"],
            finals: &["A", "C"],
            refused: &[],
            tuples: vec![tuple("G", "admin", "*"), tuple("G", "member", "w")],
        },
    );
    let refused = evaluate(&ops, &context());
    assert!(refused.refused.contains("W"));
}
