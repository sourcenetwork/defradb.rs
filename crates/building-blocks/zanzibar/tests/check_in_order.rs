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
