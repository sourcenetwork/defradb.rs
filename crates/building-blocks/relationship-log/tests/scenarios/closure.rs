//! `share` and `decrypt`: held as `read` when a resource does not name them,
//! and implied by the permissions that use a document's content or blocks
//! whatever the policy says (`design/16-permission-split.md`, section 1).

use relationship_log::{
    Collection, Context, Log, LogState, PermissionExpr, RelationRules, ResourceRules, Revision,
    DECRYPT, FINALIZE, READ, SHARE, WRITE,
};

use crate::common::{create, grant, revoke, tuple, T};

const OWNER: &str = "O";
const DOC: &str = "D";
const COLLECTION: &str = "C";

/// A note policy: `reader`, `writer`, `finalizer` and `relay`; `read` is
/// `reader`, `update` `writer`, `finalize` `finalizer`, plus whatever
/// `extra` expresses.
fn context(extra: &[(&str, PermissionExpr)]) -> Context<T> {
    let mut resource = ResourceRules::default();
    for relation in ["reader", "writer", "finalizer", "relay"] {
        resource = resource.relation(relation, RelationRules::actors());
    }
    resource = resource
        .expression(READ, PermissionExpr::relation("reader"))
        .expression(WRITE, PermissionExpr::relation("writer"))
        .expression(FINALIZE, PermissionExpr::relation("finalizer"));
    for (permission, expr) in extra {
        resource = resource.expression(*permission, expr.clone());
    }
    Context::new(vec![Revision::new().resource("note", resource)])
        .with_collection(
            COLLECTION.to_owned(),
            Collection {
                owner: OWNER.to_owned(),
                resource: "note".to_owned(),
                start: 0,
            },
        )
        .expect("collection")
}

/// The owner creates the note and grants each `(relation, actor)`.
fn state(context: Context<T>, grants: &[(&str, &str)]) -> LogState<T> {
    let mut ops = vec![create("C0", OWNER, &[], DOC, COLLECTION)];
    for (at, (relation, actor)) in grants.iter().enumerate() {
        ops.push(grant(
            &format!("G{at}"),
            OWNER,
            &["C0"],
            tuple(DOC, relation, actor),
        ));
    }
    LogState::new(Log::new(ops).expect("log"), context).expect("state")
}

fn holds(state: &LogState<T>, actor: &str, permission: &str) -> bool {
    state
        .holds_permission(&DOC.to_owned(), &actor.to_owned(), permission)
        .expect("evaluated")
}

/// A policy that names neither: `share` and `decrypt` are `read`'s, which
/// `update` and `finalize` imply; the owner holds both; a stranger neither.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
fn share_and_decrypt_default_to_read() {
    let state = state(
        context(&[]),
        &[("reader", "R"), ("writer", "W"), ("finalizer", "F")],
    );
    for actor in [OWNER, "R", "W", "F"] {
        for permission in [READ, SHARE, DECRYPT] {
            assert!(holds(&state, actor, permission), "{actor} {permission}");
        }
    }
    for permission in [READ, SHARE, DECRYPT] {
        assert!(!holds(&state, "N", permission), "N {permission}");
    }
    assert_eq!(
        state.holders(&DOC.to_owned(), SHARE).expect("holders"),
        vec!["F", "O", "R", "W"]
    );
}

/// `share: relay` and an empty `decrypt`: a relay that does not read is sent
/// the blocks and holds no key, and the closure still gives both to
/// readers, writers and finalizers (a finalizer reads, and while identities
/// are nodes' whoever reads may hold the key).
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
fn named_share_and_decrypt_are_joined_by_the_closure() {
    let state = state(
        context(&[
            (SHARE, PermissionExpr::relation("relay")),
            (DECRYPT, PermissionExpr::Union(Vec::new())),
        ]),
        &[
            ("reader", "R"),
            ("writer", "W"),
            ("finalizer", "F"),
            ("relay", "Y"),
        ],
    );
    assert!(holds(&state, "Y", SHARE));
    assert!(!holds(&state, "Y", DECRYPT));
    assert!(!holds(&state, "Y", READ));
    for actor in ["R", "W", "F"] {
        assert!(holds(&state, actor, SHARE), "{actor}");
        assert!(holds(&state, actor, DECRYPT), "{actor}");
    }
    assert_eq!(
        state.holders(&DOC.to_owned(), READ).expect("holders"),
        vec!["F", "O", "R", "W"]
    );
}

/// A node that loses `read` keeps `share` through `relay`, and loses it
/// when `share` is `read`'s.
#[test]
#[mantra_macros::req_test("defra.acp.policy_language.share_decrypt")]
fn losing_read_keeps_a_share_held_another_way() {
    let ops = |extra: &[(&str, PermissionExpr)]| {
        let ops = vec![
            create("C0", OWNER, &[], DOC, COLLECTION),
            grant("G0", OWNER, &["C0"], tuple(DOC, "reader", "Y")),
            grant("G1", OWNER, &["G0"], tuple(DOC, "relay", "Y")),
            revoke("R0", OWNER, &["G1"], tuple(DOC, "reader", "Y")),
        ];
        LogState::new(Log::new(ops).expect("log"), context(extra)).expect("state")
    };
    let wider = ops(&[(
        SHARE,
        PermissionExpr::Union(vec![
            PermissionExpr::relation("reader"),
            PermissionExpr::relation("relay"),
        ]),
    )]);
    assert!(!holds(&wider, "Y", READ));
    assert!(holds(&wider, "Y", SHARE));
    let default = ops(&[]);
    assert!(!holds(&default, "Y", SHARE));
}
