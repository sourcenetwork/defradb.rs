//! The instances of `alloy/policy_fork.als` that show a behaviour. Settling a
//! fork is the caller's (stage 7): the library takes the revisions in force
//! as one chain, and a version on a losing side is not in it. Each test
//! evaluates one log twice: with the revisions a peer held before the winning
//! side arrived (`K1` in the model), and with all of them.
//!
//! The model's relations have no objects; here they are relations of the one
//! collection the operations touch, owned by the model's `Owner`.

use relationship_log::{Collection, Context, RelationRules, ResourceRules, Revision};

use crate::common::{bump, check, evaluate, grant, tuple, Expect, T};

fn revision(manages: &[(&str, &str)]) -> Revision {
    let mut rules = ResourceRules::default();
    for relation in ["rel0", "rel1", "rel2"] {
        let mut relation_rules = RelationRules::actors();
        for (manager, managed) in manages {
            if *managed == relation {
                relation_rules = relation_rules.managed_by(*manager);
            }
        }
        rules = rules.relation(relation, relation_rules);
    }
    Revision::new().resource("res", rules)
}

fn context(chain: Vec<Revision>, versions: &[(&str, usize)]) -> Context<T> {
    let mut context = Context::new(chain)
        .with_collection(
            "C".to_owned(),
            Collection {
                owner: "Owner".to_owned(),
                resource: "res".to_owned(),
                start: 0,
            },
        )
        .expect("collection");
    for (version, at) in versions {
        context = context
            .with_version((*version).to_owned(), *at)
            .expect("version");
    }
    context
}

/// Rev1 is the genesis; Rev0 and Rev2 follow it and Rev0 has the lower CID.
/// Both let rel2 manage rel0. The owner bumps to Rev2, then makes User0 a
/// rel2, and User0 grants rel0.
#[test]
fn pf5_winner_arrives_bump_undone() {
    let ops = [
        grant("G1", "Owner", &[], tuple("C", "rel2", "User0")),
        grant("G2", "User0", &[], tuple("C", "rel1", "User0")),
        bump("B0", "User0", &[], "C", "rev2"),
        bump("B1", "Owner", &[], "C", "rev2"),
        grant("G0", "Owner", &["B1"], tuple("C", "rel2", "User0")),
        grant("G3", "User0", &["G0"], tuple("C", "rel0", "User0")),
    ];
    let manages = [("rel2", "rel0")];
    let held = context(vec![revision(&[]), revision(&manages)], &[("rev2", 1)]);
    check(
        &evaluate(&ops, &held),
        Expect {
            valid: &["B1", "G0", "G1", "G3"],
            finals: &["B1", "G0", "G1"],
            refused: &["B0", "G2"],
            tuples: vec![tuple("C", "rel2", "User0"), tuple("C", "rel0", "User0")],
        },
    );
    let all = context(vec![revision(&[]), revision(&manages)], &[("rev0", 1)]);
    check(
        &evaluate(&ops, &all),
        Expect {
            valid: &["B1", "G0", "G1"],
            finals: &["B1", "G0", "G1"],
            refused: &["B0", "G2", "G3"],
            tuples: vec![tuple("C", "rel2", "User0")],
        },
    );
}

/// Rev2 is the genesis and lets rel1 manage rel0; Rev0 and Rev1 follow it,
/// manage nothing, and Rev0 has the lower CID. The owner bumps to Rev1.
#[test]
fn pf6_refused_then_valid() {
    let ops = [
        grant("G0", "Owner", &[], tuple("C", "rel1", "User0")),
        bump("B0", "Owner", &[], "C", "rev1"),
        bump("B1", "User0", &[], "C", "rev2"),
        grant("G1", "User0", &["G0", "B0"], tuple("C", "rel0", "User0")),
    ];
    let genesis = [("rel1", "rel0")];
    let held = context(vec![revision(&genesis), revision(&[])], &[("rev1", 1)]);
    check(
        &evaluate(&ops, &held),
        Expect {
            valid: &["B0", "G0"],
            finals: &["B0", "G0"],
            refused: &["B1", "G1"],
            tuples: vec![tuple("C", "rel1", "User0")],
        },
    );
    let all = context(vec![revision(&genesis), revision(&[])], &[("rev0", 1)]);
    check(
        &evaluate(&ops, &all),
        Expect {
            valid: &["B0", "G0", "G1"],
            finals: &["B0", "G0"],
            refused: &["B1"],
            tuples: vec![tuple("C", "rel1", "User0"), tuple("C", "rel0", "User0")],
        },
    );
}
