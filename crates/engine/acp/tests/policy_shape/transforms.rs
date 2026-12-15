//! The transforms a discretionary policy gets: `update` and `finalize` imply
//! `read`, and the owner holds every permission.

use std::sync::Arc;

use acp::{MemoryZanzibarStore, PermissionEngine, Policy, Relationship, ZanzibarStore};
use identity::Did;

use super::{accepted, publish, NOTE};

fn did(name: &str) -> Did {
    Did::new(format!("did:key:{name}")).unwrap()
}

/// Whether each actor holds `permission` on note `n1`, which `owner` owns,
/// after each `(relation, actor)` grant.
fn holds(policy: &Policy, grants: &[(&str, &str)], permission: &str, actors: &[&str]) -> Vec<bool> {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut relationships = vec![Relationship::with_entity(
            "note",
            "n1",
            "owner",
            did("owner"),
        )];
        for (relation, actor) in grants {
            relationships.push(Relationship::with_entity(
                "note",
                "n1",
                *relation,
                did(actor),
            ));
        }
        for relationship in relationships {
            store
                .store_relationship(&policy.id, &relationship)
                .await
                .unwrap();
        }
        let mut engine = PermissionEngine::new(store);
        engine.add_policy(policy);
        let mut answers = Vec::new();
        for actor in actors {
            answers.push(
                engine
                    .check(&policy.id, "note", "n1", permission, &did(actor))
                    .await
                    .unwrap(),
            );
        }
        answers
    })
    .unwrap()
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.implied_read")]
fn update_and_finalize_holders_read() {
    let policy = publish(NOTE).unwrap();
    let grants = [
        ("writer", "wanda"),
        ("finalizer", "fin"),
        ("reader", "rita"),
    ];
    assert_eq!(
        holds(
            &policy,
            &grants,
            "read",
            &["wanda", "fin", "rita", "nobody"]
        ),
        [true, true, true, false]
    );
    assert_eq!(
        holds(&policy, &grants, "update", &["wanda", "fin", "rita"]),
        [true, false, false]
    );
    assert_eq!(
        holds(&policy, &grants, "finalize", &["wanda", "fin", "rita"]),
        [false, true, false]
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.implied_read")]
fn read_without_update_or_finalize_is_unchanged() {
    let policy = publish(
        r#"
name: plain
resources:
- name: note
  relations:
  - name: reader
    types: [actor]
  permissions:
  - name: read
    expr: reader
  - name: delete
"#,
    )
    .unwrap();
    assert_eq!(
        holds(&policy, &[("reader", "rita")], "read", &["rita", "nobody"]),
        [true, false]
    );
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.owner_holds_all")]
fn the_owner_holds_every_permission() {
    let policy = publish(NOTE).unwrap();
    for permission in ["read", "update", "delete", "finalize"] {
        assert_eq!(
            holds(&policy, &[], permission, &["owner", "nobody"]),
            [true, false],
            "{permission}"
        );
    }
}

#[test]
#[mantra_macros::req_test("defra.acp.policy_language.finalize")]
fn finalize_is_optional_and_create_in_permissions_is_ordinary() {
    let without = NOTE.replace("  - name: finalize\n    expr: finalizer\n", "");
    accepted(&without);
    let only_owner = NOTE.replace(
        "  - name: finalize\n    expr: finalizer\n",
        "  - name: finalize\n",
    );
    accepted(&only_owner);
    accepted(&NOTE.replace(
        "  - name: delete\n  - name: finalize",
        "  - name: delete\n  - name: create\n    expr: reader - writer\n  - name: weak_create\n    expr: writer & reader\n  - name: finalize",
    ));
}
