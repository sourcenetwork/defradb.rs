use std::sync::Arc;

use zanzibar::{
    store::{MemoryZanzibarStore, ZanzibarStore},
    Did, PermissionEngine, Policy, Relation, RelationExpression, Relationship, Resource,
};

/// Relations checked in order with one shared cache decide each exactly as
/// a check of its own does, stop at the first refused, and a cycle met while
/// deciding one relation does not change the answer for a later one.
#[test]
fn relations_in_order_decide_as_separate_checks() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let computed = |name, expression| {
            Relation::computed(name, RelationExpression::parse(expression).unwrap())
        };
        let policy = Policy::new("policy", "shared arms and a cycle").with_resource(
            Resource::new("node")
                .with_relation(Relation::direct("owner"))
                .with_relation(Relation::direct("grant"))
                .with_relation(computed("x", "grant + y"))
                .with_relation(computed("y", "x"))
                .with_relation(computed("get", "owner + x"))
                .with_relation(computed("update", "owner + y")),
        );
        policy.validate().unwrap();
        engine.add_policy(&policy);
        let owner = Did::new("did:key:owner").unwrap();
        let granted = Did::new("did:key:granted").unwrap();
        let stranger = Did::new("did:key:stranger").unwrap();
        for (relation, subject) in [("owner", &owner), ("grant", &granted)] {
            store
                .store_relationship(
                    "policy",
                    &Relationship::with_entity("node", "1", relation, subject.clone()),
                )
                .await
                .unwrap();
        }
        let orders: [&[&str]; 5] = [
            &["get", "update"],
            &["update", "get"],
            &["y", "x"],
            &["x", "y", "get"],
            &["owner", "get", "update"],
        ];
        for subject in [&owner, &granted, &stranger] {
            for order in orders {
                let mut separate = Vec::new();
                for relation in order {
                    let granted = engine
                        .check("policy", "node", "1", relation, subject)
                        .await
                        .unwrap();
                    separate.push(granted);
                    if !granted {
                        break;
                    }
                }
                let together: Vec<bool> = engine
                    .check_in_order("policy", "node", "1", order.iter().copied(), subject)
                    .await
                    .into_iter()
                    .map(Result::unwrap)
                    .collect();
                assert_eq!(together, separate, "{subject} {order:?}");
            }
        }
    })
    .unwrap()
}

/// Each relation gets the full step budget a check of its own gets: two
/// relations whose traversals each fit but whose sum does not are both
/// granted, not refused with a limit error.
#[test]
fn each_relation_keeps_the_work_limit_a_check_of_its_own_gets() {
    use zanzibar::engine::MAX_EVALUATION_STEPS;

    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        // Each permission walks `arms` empty `_this` branches and then the
        // `grant` relation: on its own that fits the step budget, the two
        // together do not.
        let arms = MAX_EVALUATION_STEPS * 3 / 5;
        let wide = || {
            let mut exprs = vec![RelationExpression::This; arms];
            exprs.push(RelationExpression::computed_userset("grant"));
            RelationExpression::Union(exprs)
        };
        let policy = Policy::new("policy", "two wide grants").with_resource(
            Resource::new("node")
                .with_relation(Relation::direct("grant"))
                .with_relation(Relation::computed("a-grant", wide()))
                .with_relation(Relation::computed("b-grant", wide())),
        );
        policy.validate().unwrap();
        engine.add_policy(&policy);
        let caller = Did::new("did:key:caller").unwrap();
        store
            .store_relationship(
                "policy",
                &Relationship::with_entity("node", "1", "grant", caller.clone()),
            )
            .await
            .unwrap();

        for relation in ["a-grant", "b-grant"] {
            assert!(
                engine
                    .check("policy", "node", "1", relation, &caller)
                    .await
                    .unwrap(),
                "{relation} alone is within the limit"
            );
        }

        let outcomes = engine
            .check_in_order("policy", "node", "1", ["a-grant", "b-grant"], &caller)
            .await;
        assert_eq!(
            outcomes.len(),
            2,
            "each relation is decided, not refused when their traversals sum past the limit"
        );
        assert!(outcomes.iter().all(|outcome| matches!(outcome, Ok(true))));
    })
    .unwrap()
}
