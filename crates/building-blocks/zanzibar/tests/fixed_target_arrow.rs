//! The fixed-target arrow: `resource->object->relation`. It names its one
//! target in the expression, so an object whose parent is implicit (a
//! collection whose parent is always the node) needs no parent tuple.
//!
//! Mirrors Lean `NacCollectionScope.one_parent_tuple_arrow` — a fixed arrow is
//! a `TupleToUserset` with exactly one parent tuple — and
//! `no_parent_tuple_grants_only_relations` — a stored-parent arrow with no
//! tuple grants nothing.

use std::sync::Arc;

use zanzibar::{
    store::{MemoryZanzibarStore, ZanzibarStore},
    Did, Error, PermissionEngine, Policy, Relation, RelationExpression, Relationship, Resource,
    StepResult,
};

fn did(name: &str) -> Did {
    Did::new(name).unwrap()
}

/// A policy whose `document` resource reads `reader` on the node through both
/// arrows: `parent->reader` (a stored parent tuple) and
/// `node->singleton->reader` (the fixed target).
fn policy_with(kind: &str) -> Policy {
    let reader_arm = if kind == "fixed" {
        RelationExpression::fixed_target_userset("node", "singleton", "reader")
    } else {
        RelationExpression::tuple_to_userset("parent", "reader")
    };
    Policy::new("policy", "fixed vs stored parent")
        .with_resource(
            Resource::new("node")
                .with_relation(Relation::direct("owner"))
                .with_relation(Relation::computed(
                    "reader",
                    RelationExpression::union(vec![
                        RelationExpression::this(),
                        RelationExpression::computed_userset("owner"),
                    ]),
                )),
        )
        .with_resource(
            Resource::new("document")
                .with_relation(Relation::direct("parent"))
                .with_relation(Relation::computed(
                    "read",
                    RelationExpression::union(vec![RelationExpression::this(), reader_arm]),
                )),
        )
}

async fn store_with_granted_reader(store: &MemoryZanzibarStore, reader: &Did) {
    store
        .store_relationship(
            "policy",
            &Relationship::with_entity("node", "singleton", "owner", did("did:key:node")),
        )
        .await
        .unwrap();
    store
        .store_relationship(
            "policy",
            &Relationship::with_entity("node", "singleton", "reader", reader.clone()),
        )
        .await
        .unwrap();
}

/// A fixed arrow decides exactly as a stored-parent arrow with one tuple to
/// the same object: the drop of that tuple changes no answer.
#[test]
fn a_fixed_arrow_equals_a_stored_arrow_with_one_parent_tuple() {
    workers::block_on(async {
        let reader = did("did:key:reader");
        let stranger = did("did:key:stranger");

        let fixed_store = Arc::new(MemoryZanzibarStore::new());
        let mut fixed = PermissionEngine::new(fixed_store.clone());
        fixed.add_policy(&policy_with("fixed"));
        store_with_granted_reader(&fixed_store, &reader).await;

        let stored_store = Arc::new(MemoryZanzibarStore::new());
        let mut stored = PermissionEngine::new(stored_store.clone());
        stored.add_policy(&policy_with("stored"));
        store_with_granted_reader(&stored_store, &reader).await;
        // The one parent tuple the fixed arrow omits.
        stored_store
            .store_relationship(
                "policy",
                &Relationship::new(
                    "document",
                    "doc",
                    "parent",
                    zanzibar::Subject::entity_set("node", "singleton", ""),
                ),
            )
            .await
            .unwrap();

        for subject in [&reader, &stranger, &did("did:key:node")] {
            let from_fixed = fixed
                .check("policy", "document", "doc", "read", subject)
                .await
                .unwrap();
            let from_stored = stored
                .check("policy", "document", "doc", "read", subject)
                .await
                .unwrap();
            assert_eq!(
                from_fixed, from_stored,
                "fixed and stored parent arrows disagree for {subject}"
            );
            assert_eq!(
                from_fixed,
                subject == &reader || subject == &did("did:key:node"),
                "the node's reader (and owner) reads through either arrow"
            );
        }
    })
    .unwrap();
}

/// With no parent tuple, the stored arrow reaches no parent and grants nothing;
/// the fixed arrow still names the node, so it grants what the node grants.
#[test]
fn a_stored_arrow_without_a_parent_tuple_grants_nothing_but_the_fixed_one_does() {
    workers::block_on(async {
        let reader = did("did:key:reader");

        let fixed_store = Arc::new(MemoryZanzibarStore::new());
        let mut fixed = PermissionEngine::new(fixed_store.clone());
        fixed.add_policy(&policy_with("fixed"));
        store_with_granted_reader(&fixed_store, &reader).await;

        let stored_store = Arc::new(MemoryZanzibarStore::new());
        let mut stored = PermissionEngine::new(stored_store.clone());
        stored.add_policy(&policy_with("stored"));
        store_with_granted_reader(&stored_store, &reader).await;

        assert!(
            fixed
                .check("policy", "document", "doc", "read", &reader)
                .await
                .unwrap(),
            "the fixed arrow reaches the node with no parent tuple"
        );
        assert!(
            !stored
                .check("policy", "document", "doc", "read", &reader)
                .await
                .unwrap(),
            "a stored arrow with no parent tuple grants nothing"
        );
    })
    .unwrap();
}

/// A fixed arrow to an object that does not exist grants nothing: there is no
/// tuple to read, and the target relation still evaluates (to no).
#[test]
fn a_fixed_arrow_to_a_missing_object_grants_nothing() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let policy = Policy::new("policy", "missing target")
            .with_resource(
                Resource::new("node")
                    .with_relation(Relation::direct("owner"))
                    .with_relation(Relation::computed(
                        "reader",
                        RelationExpression::union(vec![
                            RelationExpression::this(),
                            RelationExpression::computed_userset("owner"),
                        ]),
                    )),
            )
            .with_resource(Resource::new("document").with_relation(Relation::computed(
                "read",
                // `nowhere` is an object of `node` that no tuple names.
                RelationExpression::fixed_target_userset("node", "nowhere", "reader"),
            )));
        engine.add_policy(&policy);
        store
            .store_relationship(
                "policy",
                &Relationship::with_entity("node", "singleton", "owner", did("did:key:node")),
            )
            .await
            .unwrap();

        for subject in [did("did:key:node"), did("did:key:reader")] {
            assert!(
                !engine
                    .check("policy", "document", "doc", "read", &subject)
                    .await
                    .unwrap(),
                "a fixed arrow to a missing object grants nothing"
            );
        }
    })
    .unwrap();
}

/// A fixed-target arrow has no text form: it is built in code and stored as
/// JSON, so the two-arrow spelling stays the refusal it always was for DAC
/// YAML and `collection.create` expressions.
#[test]
fn a_two_arrow_expression_is_still_refused() {
    let stored = RelationExpression::parse("parent->reader").unwrap();
    assert_eq!(
        stored,
        RelationExpression::tuple_to_userset("parent", "reader")
    );

    let computed = RelationExpression::parse("reader").unwrap();
    assert_eq!(computed, RelationExpression::computed_userset("reader"));

    for refused in [
        "node->singleton->reader",
        "a->b->c",
        "node->singleton->reader->x",
        "node->->reader",
        "node->singleton->",
    ] {
        assert!(
            RelationExpression::parse(refused).is_err(),
            "{refused} must not parse"
        );
    }
}

/// A fixed target's object and relation must exist in the policy, or the policy
/// does not validate.
#[test]
fn a_fixed_target_must_name_a_declared_object_and_relation() {
    let missing_relation = Policy::new("policy", "bad fixed target")
        .with_resource(Resource::new("node").with_relation(Relation::direct("owner")))
        .with_resource(Resource::new("document").with_relation(Relation::computed(
            "read",
            RelationExpression::fixed_target_userset("node", "singleton", "reader"),
        )));
    let error = missing_relation.validate().unwrap_err();
    assert!(
        error.to_string().contains("reader"),
        "the refusal names the missing relation: {error}"
    );

    let declared = Policy::new("policy", "good fixed target")
        .with_resource(Resource::new("node").with_relation(Relation::direct("reader")))
        .with_resource(Resource::new("document").with_relation(Relation::computed(
            "read",
            RelationExpression::fixed_target_userset("node", "singleton", "reader"),
        )));
    declared.validate().unwrap();
}

/// A fixed arrow whose target cycles back onto its own trail truncates: the
/// same `false` a cycling computed userset gives, never a grant.
#[test]
fn a_fixed_target_that_cycles_back_grants_nothing() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        // `read` on a document asks `read` on the same document's node — which
        // is the same resource and object only because the target names it so.
        let policy = Policy::new("policy", "self cycle").with_resource(
            Resource::new("document").with_relation(Relation::computed(
                "read",
                RelationExpression::fixed_target_userset("document", "doc", "read"),
            )),
        );
        engine.add_policy(&policy);
        assert!(
            !engine
                .check("policy", "document", "doc", "read", &did("did:key:reader"))
                .await
                .unwrap(),
            "a fixed target that names its own node truncates to false"
        );
    })
    .unwrap();
}

/// A fixed arrow whose cycle runs through a second node back to the node an
/// earlier arrow named: `doc#read -> node#reader -> doc2#read -> node#reader`.
/// The asked node is not on that cycle, so only the trail entry the first
/// arrow added stops it, and the check answers `false` instead of running
/// until its budget refuses it.
#[test]
fn a_fixed_target_cycle_through_a_second_node_grants_nothing() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let policy = Policy::new("policy", "two-node cycle")
            .with_resource(Resource::new("node").with_relation(Relation::computed(
                "reader",
                RelationExpression::fixed_target_userset("document", "doc2", "read"),
            )))
            .with_resource(Resource::new("document").with_relation(Relation::computed(
                "read",
                RelationExpression::fixed_target_userset("node", "singleton", "reader"),
            )));
        policy.validate().unwrap();
        engine.add_policy(&policy);
        assert!(
            !engine
                .check("policy", "document", "doc", "read", &did("did:key:reader"))
                .await
                .unwrap(),
            "a cycle back onto an arrow's own target truncates to false"
        );
    })
    .unwrap();
}

/// A fixed arrow on the subtract side of a `Difference` that cycles back is a
/// truncation, and a truncated exclusion is never a grant: the check refuses
/// with `IndeterminateExclusion` instead of answering yes.
#[test]
fn a_cycling_fixed_target_on_the_subtract_side_refuses_the_exclusion() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let policy = Policy::new("policy", "truncated exclusion").with_resource(
            Resource::new("document").with_relation(Relation::computed(
                "read",
                RelationExpression::difference(
                    RelationExpression::this(),
                    // The subtract side names its own node: it cycles.
                    RelationExpression::fixed_target_userset("document", "doc", "read"),
                ),
            )),
        );
        engine.add_policy(&policy);
        let reader = did("did:key:reader");
        // The base must hold, or Difference short-circuits without reading
        // the subtract side at all.
        store
            .store_relationship(
                "policy",
                &Relationship::with_entity("document", "doc", "read", reader.clone()),
            )
            .await
            .unwrap();

        assert!(
            matches!(
                engine
                    .check("policy", "document", "doc", "read", &reader)
                    .await,
                Err(Error::IndeterminateExclusion)
            ),
            "a truncated exclusion is refused, never granted"
        );
    })
    .unwrap();
}

/// `explain` walks the same fixed-target edges a check reads, charges the same
/// budget and reports the cycle: one more step than a check consumes, never a
/// silently shorter trace.
#[test]
fn explain_reports_the_fixed_target_and_its_cycle() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let policy = Policy::new("policy", "explained fixed target")
            .with_resource(
                Resource::new("node")
                    .with_relation(Relation::direct("owner"))
                    .with_relation(Relation::computed(
                        "reader",
                        RelationExpression::union(vec![
                            RelationExpression::this(),
                            RelationExpression::computed_userset("owner"),
                        ]),
                    )),
            )
            .with_resource(Resource::new("document").with_relation(Relation::computed(
                "read",
                RelationExpression::fixed_target_userset("node", "singleton", "reader"),
            )));
        engine.add_policy(&policy);
        let reader = did("did:key:reader");
        store
            .store_relationship(
                "policy",
                &Relationship::with_entity("node", "singleton", "reader", reader.clone()),
            )
            .await
            .unwrap();

        let explanation = engine
            .explain("policy", "document", "doc", "read", &reader)
            .await
            .unwrap();
        assert!(explanation.granted);
        assert!(
            explanation
                .trace
                .steps
                .iter()
                .any(|step| step.expression_type == "FixedTargetUserset"),
            "the explanation names the fixed-target arm"
        );
        assert!(
            explanation
                .trace
                .steps
                .iter()
                .any(|step| step.expression_type == "FixedTargetUserset (result)"
                    && matches!(step.result, StepResult::Granted)),
            "the explanation names the target's grant"
        );

        // A cycle on the same arrow is skipped, and the check it explains
        // answers no.
        let cyclic = Policy::new("cyclic", "cyclic fixed target").with_resource(
            Resource::new("document").with_relation(Relation::computed(
                "read",
                RelationExpression::fixed_target_userset("document", "doc", "read"),
            )),
        );
        let mut engine = PermissionEngine::new(store.clone());
        engine.add_policy(&cyclic);
        let explanation = engine
            .explain("cyclic", "document", "doc", "read", &reader)
            .await
            .unwrap();
        assert!(!explanation.granted);
        assert!(
            explanation.trace.steps.iter().any(|step| {
                step.expression_type == "FixedTargetUserset target"
                    && matches!(step.result, StepResult::Skipped)
            }),
            "the explanation names the cycle it skipped"
        );
    })
    .unwrap();
}

/// The collection resource's shape: the fixed arrow is the first arm of a
/// `Union` beside the owner arm. The check grants through the arrow, and the
/// explanation reports the grant as that first branch. A `Union`'s branches
/// are evaluated without a trace of their own, so the arrow inside it is
/// named by its branch, not by a `FixedTargetUserset` step.
#[test]
fn a_fixed_target_inside_a_union_grants_and_is_explained_as_its_branch() {
    workers::block_on(async {
        let store = Arc::new(MemoryZanzibarStore::new());
        let mut engine = PermissionEngine::new(store.clone());
        let policy = Policy::new("policy", "collection shape")
            .with_resource(Resource::new("node").with_relation(Relation::direct("patch")))
            .with_resource(
                Resource::new("collection")
                    .with_relation(Relation::direct("owner"))
                    .with_relation(Relation::computed(
                        "patch",
                        RelationExpression::union(vec![
                            RelationExpression::fixed_target_userset("node", "singleton", "patch"),
                            RelationExpression::computed_userset("owner"),
                        ]),
                    )),
            );
        policy.validate().unwrap();
        engine.add_policy(&policy);
        let holder = did("did:key:holder");
        store
            .store_relationship(
                "policy",
                &Relationship::with_entity("node", "singleton", "patch", holder.clone()),
            )
            .await
            .unwrap();

        assert!(engine
            .check("policy", "collection", "c", "patch", &holder)
            .await
            .unwrap());
        let explanation = engine
            .explain("policy", "collection", "c", "patch", &holder)
            .await
            .unwrap();
        assert!(explanation.granted, "explain agrees with the check");
        assert!(
            explanation.trace.steps.iter().any(|step| {
                step.expression_type == "Union branch 1"
                    && matches!(step.result, StepResult::Granted)
            }),
            "the node arm, the union's first branch, is the one that granted"
        );
        assert!(
            !engine
                .check("policy", "collection", "c", "patch", &did("did:key:other"))
                .await
                .unwrap(),
            "no node grant and no owner: refused"
        );
    })
    .unwrap();
}

/// A policy holding a fixed arrow survives a JSON round trip: the store keeps
/// policy bodies as JSON, so the variant must serialize and deserialize to
/// itself.
#[test]
fn a_policy_with_a_fixed_target_round_trips_through_json() {
    let policy = Policy::new("policy", "round trip")
        .with_resource(Resource::new("node").with_relation(Relation::direct("reader")))
        .with_resource(Resource::new("document").with_relation(Relation::computed(
            "read",
            RelationExpression::fixed_target_userset("node", "singleton", "reader"),
        )));
    let json = serde_json::to_string(&policy).unwrap();
    let back: Policy = serde_json::from_str(&json).unwrap();
    assert_eq!(back, policy);
    assert!(json.contains("fixed_target_userset"));
}
