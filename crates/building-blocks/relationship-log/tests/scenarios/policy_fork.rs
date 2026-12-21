//! The instances of `alloy/policy_fork.als` that show a behaviour. The
//! revisions in force come from the fork rule ([`Chain`]) over the revisions
//! held, and a version is in the context only when the revision it commits
//! to is in force. Each test evaluates one log twice: with the revisions a
//! peer held before the winning side arrived (`K1` in the model), and with
//! all of them. A version is named after the revision it commits to.
//!
//! The model's relations have no objects; here they are relations of the one
//! collection the operations touch, owned by the model's `Owner`.

use std::collections::BTreeMap;

use relationship_log::{Chain, Collection, Context, RelationRules, ResourceRules, Revision};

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

type Held<'h> = &'h [(&'h str, Option<&'h str>, &'h [(&'h str, &'h str)])];

/// The context of the revisions `held` (name, the revision it follows, what
/// it manages) as the fork rule settles them from `genesis`.
fn settled(genesis: &str, held: Held<'_>) -> Context<T> {
    let chain = Chain::settle(
        &genesis.to_owned(),
        held.iter()
            .map(|(name, follows, _)| ((*name).to_owned(), follows.map(str::to_owned))),
    );
    let manages: BTreeMap<&str, &[(&str, &str)]> = held
        .iter()
        .map(|(name, _, manages)| (*name, *manages))
        .collect();
    let revisions = chain
        .in_force()
        .iter()
        .map(|name| revision(manages[name.as_str()]))
        .collect();
    let mut context = Context::new(revisions)
        .with_collection(
            "C".to_owned(),
            Collection {
                owner: "Owner".to_owned(),
                resource: "res".to_owned(),
                start: 0,
            },
        )
        .expect("collection");
    for (at, name) in chain.in_force().iter().enumerate() {
        context = context.with_version(name.clone(), at).expect("version");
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
    let rev1 = ("rev1", None, &[][..]);
    let rev0 = ("rev0", Some("rev1"), &manages[..]);
    let rev2 = ("rev2", Some("rev1"), &manages[..]);
    let held = settled("rev1", &[rev1, rev2]);
    check(
        &evaluate(&ops, &held),
        Expect {
            valid: &["B1", "G0", "G1", "G3"],
            finals: &["B1", "G0", "G1"],
            refused: &["B0", "G2"],
            tuples: vec![tuple("C", "rel2", "User0"), tuple("C", "rel0", "User0")],
        },
    );
    let all = settled("rev1", &[rev1, rev0, rev2]);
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
    let rev2 = ("rev2", None, &genesis[..]);
    let rev0 = ("rev0", Some("rev2"), &[][..]);
    let rev1 = ("rev1", Some("rev2"), &[][..]);
    let held = settled("rev2", &[rev2, rev1]);
    check(
        &evaluate(&ops, &held),
        Expect {
            valid: &["B0", "G0"],
            finals: &["B0", "G0"],
            refused: &["B1", "G1"],
            tuples: vec![tuple("C", "rel1", "User0")],
        },
    );
    let all = settled("rev2", &[rev2, rev0, rev1]);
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

/// The stage 7 case: the owner bumps C to each side of a fork without
/// either bump having seen the other. Rev1 is the genesis and manages
/// nothing; Rev0 lets rel2 manage rel0, Rev2 lets rel1 manage rel0, and Rev0
/// has the lower CID. On each side a manager grants rel0 after the bump to
/// it. A node that holds only Rev2 counts the grant made under Rev2; once
/// Rev0 arrives, only the grant made under Rev0 counts, and the bump to Rev2
/// stands with no effect.
#[test]
fn two_bumps_to_opposite_sides_of_a_fork_only_the_winners_counts() {
    let ops = [
        grant("G0", "Owner", &[], tuple("C", "rel2", "User0")),
        grant("G1", "Owner", &["G0"], tuple("C", "rel1", "User1")),
        bump("B0", "Owner", &["G1"], "C", "rev0"),
        bump("B2", "Owner", &["G1"], "C", "rev2"),
        grant("U0", "User0", &["B0"], tuple("C", "rel0", "User0")),
        grant("U1", "User1", &["B2"], tuple("C", "rel0", "User1")),
    ];
    let rev1 = ("rev1", None, &[][..]);
    let rev0 = ("rev0", Some("rev1"), &[("rel2", "rel0")][..]);
    let rev2 = ("rev2", Some("rev1"), &[("rel1", "rel0")][..]);
    let losing_side = settled("rev1", &[rev1, rev2]);
    check(
        &evaluate(&ops, &losing_side),
        Expect {
            valid: &["B0", "B2", "G0", "G1", "U1"],
            finals: &["B0", "B2", "G0", "G1"],
            refused: &["U0"],
            tuples: vec![
                tuple("C", "rel2", "User0"),
                tuple("C", "rel1", "User1"),
                tuple("C", "rel0", "User1"),
            ],
        },
    );
    let both = settled("rev1", &[rev1, rev0, rev2]);
    check(
        &evaluate(&ops, &both),
        Expect {
            valid: &["B0", "B2", "G0", "G1", "U0"],
            finals: &["B0", "B2", "G0", "G1"],
            refused: &["U1"],
            tuples: vec![
                tuple("C", "rel2", "User0"),
                tuple("C", "rel1", "User1"),
                tuple("C", "rel0", "User0"),
            ],
        },
    );
}
