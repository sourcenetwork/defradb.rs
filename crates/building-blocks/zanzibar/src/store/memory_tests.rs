use rapidhash::RapidHashSet;

use super::*;

fn did(suffix: &str) -> Did {
    Did::new(format!("did:key:{suffix}")).unwrap()
}

#[test]
fn entity_store_check_has_and_delete() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let alice = did("alice");
        let bob = did("bob");
        let rel = Relationship::with_entity("doc", "d1", "reader", alice.clone());

        assert!(!store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Entity(alice.clone()))
            .await
            .unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &alice)
            .await
            .unwrap());
        assert!(!store.delete_relationship("p1", &rel).await.unwrap());

        store.store_relationship("p1", &rel).await.unwrap();
        store.store_relationship("p1", &rel).await.unwrap();

        assert!(store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Entity(alice.clone()))
            .await
            .unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Entity(bob.clone()))
            .await
            .unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d1", "writer", &Subject::Entity(alice.clone()))
            .await
            .unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d2", "reader", &Subject::Entity(alice.clone()))
            .await
            .unwrap());
        assert!(!store
            .has_relationship("p2", "doc", "d1", "reader", &Subject::Entity(alice.clone()))
            .await
            .unwrap());

        assert!(store
            .check_permission_direct("p1", "doc", "d1", "reader", &alice)
            .await
            .unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &bob)
            .await
            .unwrap());

        let subjects = store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap();
        assert_eq!(subjects, vec![Subject::Entity(alice.clone())]);
        assert!(store
            .get_relation_targets("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());

        assert!(store.delete_relationship("p1", &rel).await.unwrap());
        assert!(!store.delete_relationship("p1", &rel).await.unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Entity(alice.clone()))
            .await
            .unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &alice)
            .await
            .unwrap());
        assert!(store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap();
}

#[test]
fn wildcard_store_check_has_and_delete() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let anyone = did("anyone");
        let rel = Relationship::new("doc", "d1", "reader", Subject::Wildcard);

        assert!(!store.delete_relationship("p1", &rel).await.unwrap());

        store.store_relationship("p1", &rel).await.unwrap();
        store.store_relationship("p1", &rel).await.unwrap();

        assert!(store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Wildcard)
            .await
            .unwrap());
        assert!(store
            .check_permission_direct("p1", "doc", "d1", "reader", &anyone)
            .await
            .unwrap());
        assert_eq!(
            store
                .get_relation_subjects("p1", "doc", "d1", "reader")
                .await
                .unwrap(),
            vec![Subject::Wildcard]
        );
        assert!(store
            .get_relation_targets("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());

        assert!(store.delete_relationship("p1", &rel).await.unwrap());
        assert!(!store.delete_relationship("p1", &rel).await.unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d1", "reader", &Subject::Wildcard)
            .await
            .unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &anyone)
            .await
            .unwrap());
        assert!(store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap();
}

#[test]
fn typed_wildcard_store_check_has_and_delete() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let anyone = did("anyone");
        let user_wc = Relationship::new("doc", "d1", "reader", Subject::typed_wildcard("user"));
        let svc_wc = Relationship::new("doc", "d1", "reader", Subject::typed_wildcard("service"));

        store.store_relationship("p1", &user_wc).await.unwrap();
        store.store_relationship("p1", &user_wc).await.unwrap();
        store.store_relationship("p1", &svc_wc).await.unwrap();

        assert!(store
            .has_relationship(
                "p1",
                "doc",
                "d1",
                "reader",
                &Subject::typed_wildcard("user")
            )
            .await
            .unwrap());
        assert!(store
            .has_relationship(
                "p1",
                "doc",
                "d1",
                "reader",
                &Subject::typed_wildcard("service")
            )
            .await
            .unwrap());
        assert!(!store
            .has_relationship(
                "p1",
                "doc",
                "d1",
                "reader",
                &Subject::typed_wildcard("admin")
            )
            .await
            .unwrap());
        assert!(store
            .check_permission_direct("p1", "doc", "d1", "reader", &anyone)
            .await
            .unwrap());

        let subjects: RapidHashSet<Subject> = store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(subjects.len(), 2);
        assert!(subjects.contains(&Subject::typed_wildcard("user")));
        assert!(subjects.contains(&Subject::typed_wildcard("service")));
        assert!(store
            .get_relation_targets("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());

        assert!(store.delete_relationship("p1", &user_wc).await.unwrap());
        assert!(!store.delete_relationship("p1", &user_wc).await.unwrap());
        assert!(store
            .check_permission_direct("p1", "doc", "d1", "reader", &anyone)
            .await
            .unwrap());

        assert!(store.delete_relationship("p1", &svc_wc).await.unwrap());
        assert!(!store.delete_relationship("p1", &svc_wc).await.unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &anyone)
            .await
            .unwrap());
        assert!(store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .is_empty());
    })
    .unwrap();
}

#[test]
fn entity_set_and_mixed_bucket_subjects_and_targets() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let alice = did("alice");
        let bob = did("bob");
        let es_member = Subject::entity_set("group", "g1", "member");
        let es_admin = Subject::entity_set("group", "g1", "admin");
        let es_folder = Subject::entity_set("folder", "f1", "viewer");

        let rel_member = Relationship::new("doc", "d1", "reader", es_member.clone());
        let rel_admin = Relationship::new("doc", "d1", "reader", es_admin.clone());
        let rel_folder = Relationship::new("doc", "d1", "reader", es_folder.clone());

        store.store_relationship("p1", &rel_member).await.unwrap();
        store.store_relationship("p1", &rel_member).await.unwrap();
        store.store_relationship("p1", &rel_admin).await.unwrap();
        store.store_relationship("p1", &rel_folder).await.unwrap();

        assert!(!store
            .check_permission_direct("p1", "doc", "d1", "reader", &alice)
            .await
            .unwrap());
        assert!(store
            .has_relationship("p1", "doc", "d1", "reader", &es_member)
            .await
            .unwrap());
        assert!(store
            .has_relationship("p1", "doc", "d1", "reader", &es_admin)
            .await
            .unwrap());
        assert!(!store
            .has_relationship(
                "p1",
                "doc",
                "d1",
                "reader",
                &Subject::entity_set("group", "g1", "owner")
            )
            .await
            .unwrap());

        store
            .store_relationship(
                "p1",
                &Relationship::with_entity("doc", "d1", "reader", alice.clone()),
            )
            .await
            .unwrap();
        store
            .store_relationship(
                "p1",
                &Relationship::new("doc", "d1", "reader", Subject::Wildcard),
            )
            .await
            .unwrap();
        store
            .store_relationship(
                "p1",
                &Relationship::new("doc", "d1", "reader", Subject::typed_wildcard("user")),
            )
            .await
            .unwrap();

        assert!(store
            .check_permission_direct("p1", "doc", "d1", "reader", &bob)
            .await
            .unwrap());

        let ordered_subjects = store
            .get_relation_subjects("p1", "doc", "d1", "reader")
            .await
            .unwrap();
        assert_eq!(ordered_subjects.first(), Some(&Subject::Wildcard));
        assert_eq!(
            ordered_subjects.last(),
            Some(&Subject::Entity(alice.clone()))
        );

        let subjects: RapidHashSet<Subject> = ordered_subjects.into_iter().collect();
        assert_eq!(subjects.len(), 6);
        assert!(subjects.contains(&Subject::Entity(alice)));
        assert!(subjects.contains(&Subject::Wildcard));
        assert!(subjects.contains(&Subject::typed_wildcard("user")));
        assert!(subjects.contains(&es_member));
        assert!(subjects.contains(&es_admin));
        assert!(subjects.contains(&es_folder));

        let targets = store
            .get_relation_targets("p1", "doc", "d1", "reader")
            .await
            .unwrap();
        assert_eq!(targets.len(), 3);
        assert_eq!(
            targets
                .iter()
                .filter(|t| **t == ObjectRef::new("group", "g1"))
                .count(),
            2
        );
        assert_eq!(
            targets
                .iter()
                .filter(|t| **t == ObjectRef::new("folder", "f1"))
                .count(),
            1
        );

        assert!(store.delete_relationship("p1", &rel_admin).await.unwrap());
        assert!(!store.delete_relationship("p1", &rel_admin).await.unwrap());
        assert!(!store
            .has_relationship("p1", "doc", "d1", "reader", &es_admin)
            .await
            .unwrap());
        assert!(store
            .has_relationship("p1", "doc", "d1", "reader", &es_member)
            .await
            .unwrap());

        let remaining_targets: RapidHashSet<ObjectRef> = store
            .get_relation_targets("p1", "doc", "d1", "reader")
            .await
            .unwrap()
            .into_iter()
            .collect();
        assert_eq!(remaining_targets.len(), 2);
        assert!(remaining_targets.contains(&ObjectRef::new("group", "g1")));
        assert!(remaining_targets.contains(&ObjectRef::new("folder", "f1")));
    })
    .unwrap();
}

#[test]
fn delete_object_relationships_isolates_objects_resources_and_policies() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let alice = did("alice");

        let target_owner = Relationship::with_entity("doc", "obj1", "owner", alice.clone());
        let target_wc = Relationship::new("doc", "obj1", "reader", Subject::Wildcard);
        let target_es = Relationship::new(
            "doc",
            "obj1",
            "parent",
            Subject::entity_set("folder", "f1", "viewer"),
        );
        let sibling_obj = Relationship::with_entity("doc", "obj2", "owner", alice.clone());
        let other_res = Relationship::with_entity("folder", "obj1", "owner", alice.clone());
        let other_pol = Relationship::with_entity("doc", "obj1", "owner", alice.clone());

        for rel in [
            &target_owner,
            &target_wc,
            &target_es,
            &sibling_obj,
            &other_res,
        ] {
            store.store_relationship("p1", rel).await.unwrap();
        }
        store.store_relationship("p2", &other_pol).await.unwrap();

        store
            .delete_object_relationships("p1", "doc", "missing")
            .await
            .unwrap();
        store
            .delete_object_relationships("missing", "doc", "obj1")
            .await
            .unwrap();

        store
            .delete_object_relationships("p1", "doc", "obj1")
            .await
            .unwrap();

        assert!(!store
            .check_permission_direct("p1", "doc", "obj1", "owner", &alice)
            .await
            .unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "obj1", "reader", &alice)
            .await
            .unwrap());
        assert!(store
            .get_relation_subjects("p1", "doc", "obj1", "owner")
            .await
            .unwrap()
            .is_empty());
        assert!(store
            .get_relation_targets("p1", "doc", "obj1", "parent")
            .await
            .unwrap()
            .is_empty());
        assert!(!store
            .delete_relationship("p1", &target_owner)
            .await
            .unwrap());

        assert!(store
            .check_permission_direct("p1", "doc", "obj2", "owner", &alice)
            .await
            .unwrap());
        assert!(store
            .check_permission_direct("p1", "folder", "obj1", "owner", &alice)
            .await
            .unwrap());
        assert!(store
            .check_permission_direct("p2", "doc", "obj1", "owner", &alice)
            .await
            .unwrap());
    })
    .unwrap();
}

#[test]
fn delete_policy_isolates_policies_and_clears_relationships() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let alice = did("alice");

        store
            .store_policy(&Policy::new("p1", "policy 1"))
            .await
            .unwrap();
        store
            .store_policy(&Policy::new("p2", "policy 2"))
            .await
            .unwrap();

        let rel = Relationship::with_entity("doc", "obj1", "owner", alice.clone());
        store.store_relationship("p1", &rel).await.unwrap();
        store.store_relationship("p2", &rel).await.unwrap();

        assert!(!store.delete_policy("missing").await.unwrap());
        assert!(store.delete_policy("p1").await.unwrap());
        assert!(!store.delete_policy("p1").await.unwrap());

        assert!(!store.has_policy("p1").await.unwrap());
        assert!(!store
            .check_permission_direct("p1", "doc", "obj1", "owner", &alice)
            .await
            .unwrap());
        assert!(store
            .get_relation_subjects("p1", "doc", "obj1", "owner")
            .await
            .unwrap()
            .is_empty());

        assert!(store.has_policy("p2").await.unwrap());
        assert!(store
            .check_permission_direct("p2", "doc", "obj1", "owner", &alice)
            .await
            .unwrap());

        store.store_relationship("p1", &rel).await.unwrap();
        assert!(store
            .check_permission_direct("p1", "doc", "obj1", "owner", &alice)
            .await
            .unwrap());
    })
    .unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn concurrent_store_read_and_delete_preserves_disjoint_entries() {
    let store = Arc::new(MemoryZanzibarStore::new());
    let threads = 4usize;
    let per_thread = 100usize;

    std::thread::scope(|scope| {
        for t in 0..threads {
            let store = Arc::clone(&store);
            scope.spawn(move || {
                workers::block_on(async {
                    for i in 0..per_thread {
                        let actor = did(&format!("t{t}_{i}"));
                        let keep =
                            Relationship::with_entity("doc", "shared", "reader", actor.clone());
                        let temp = Relationship::with_entity(
                            "doc",
                            format!("temp_{t}_{i}"),
                            "owner",
                            actor.clone(),
                        );
                        store.store_relationship("p1", &keep).await.unwrap();
                        store.store_relationship("p1", &temp).await.unwrap();
                        assert!(store
                            .check_permission_direct("p1", "doc", "shared", "reader", &actor)
                            .await
                            .unwrap());
                        store
                            .delete_object_relationships("p1", "doc", &format!("temp_{t}_{i}"))
                            .await
                            .unwrap();
                    }
                })
                .unwrap();
            });
        }
    });

    workers::block_on(async {
        let subjects = store
            .get_relation_subjects("p1", "doc", "shared", "reader")
            .await
            .unwrap();
        assert_eq!(subjects.len(), threads * per_thread);
        for t in 0..threads {
            for i in 0..per_thread {
                let actor = did(&format!("t{t}_{i}"));
                assert!(store
                    .check_permission_direct("p1", "doc", "shared", "reader", &actor)
                    .await
                    .unwrap());
                assert!(
                    !store
                        .check_permission_direct(
                            "p1",
                            "doc",
                            &format!("temp_{t}_{i}"),
                            "owner",
                            &actor,
                        )
                        .await
                        .unwrap()
                );
            }
        }
    })
    .unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn concurrent_same_object_insert_eviction_and_monotonic_visibility() {
    let store = Arc::new(MemoryZanzibarStore::new());
    let rounds = 200usize;
    let owner = did("owner");
    let checker = did("checker");

    // 1. Monotonic first-insert visibility on fresh objects: once `has_relationship`
    // sees the first entry, `get_relation_subjects`, `check_permission_direct`, and
    // `get_relation_targets` must not observe an empty bucket.
    let writer_done = Arc::new(AtomicBool::new(false));
    std::thread::scope(|scope| {
        let writer_store = Arc::clone(&store);
        let writer_done_w = Arc::clone(&writer_done);
        let owner_w = owner.clone();
        scope.spawn(move || {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                workers::block_on(async {
                    for i in 0..rounds {
                        let obj = format!("fresh_{i}");
                        writer_store
                            .store_relationship(
                                "p1",
                                &Relationship::with_entity("doc", &obj, "owner", owner_w.clone()),
                            )
                            .await
                            .unwrap();
                        writer_store
                            .store_relationship(
                                "p1",
                                &Relationship::new(
                                    "doc",
                                    &obj,
                                    "twc",
                                    Subject::typed_wildcard("user"),
                                ),
                            )
                            .await
                            .unwrap();
                        writer_store
                            .store_relationship(
                                "p1",
                                &Relationship::new(
                                    "doc",
                                    &obj,
                                    "es",
                                    Subject::entity_set("group", "g1", "member"),
                                ),
                            )
                            .await
                            .unwrap();
                    }
                })
                .unwrap();
            }));
            writer_done_w.store(true, Ordering::Release);
            if let Err(payload) = result {
                std::panic::resume_unwind(payload);
            }
        });

        let reader_store = Arc::clone(&store);
        let writer_done_r = Arc::clone(&writer_done);
        let owner_r = owner.clone();
        let checker_r = checker.clone();
        scope.spawn(move || {
            workers::block_on(async {
                let owner_subj = Subject::Entity(owner_r);
                let twc_subj = Subject::typed_wildcard("user");
                let es_subj = Subject::entity_set("group", "g1", "member");
                for i in 0..rounds {
                    let obj = format!("fresh_{i}");
                    while !reader_store
                        .has_relationship("p1", "doc", &obj, "owner", &owner_subj)
                        .await
                        .unwrap()
                    {
                        assert!(
                            !writer_done_r.load(Ordering::Acquire)
                                || reader_store
                                    .has_relationship("p1", "doc", &obj, "owner", &owner_subj)
                                    .await
                                    .unwrap(),
                            "writer finished without publishing owner on {obj}"
                        );
                        std::hint::spin_loop();
                    }
                    assert!(!reader_store
                        .get_relation_subjects("p1", "doc", &obj, "owner")
                        .await
                        .unwrap()
                        .is_empty());

                    while !reader_store
                        .has_relationship("p1", "doc", &obj, "twc", &twc_subj)
                        .await
                        .unwrap()
                    {
                        assert!(
                            !writer_done_r.load(Ordering::Acquire)
                                || reader_store
                                    .has_relationship("p1", "doc", &obj, "twc", &twc_subj)
                                    .await
                                    .unwrap(),
                            "writer finished without publishing typed wildcard on {obj}"
                        );
                        std::hint::spin_loop();
                    }
                    assert!(reader_store
                        .check_permission_direct("p1", "doc", &obj, "twc", &checker_r)
                        .await
                        .unwrap());

                    while !reader_store
                        .has_relationship("p1", "doc", &obj, "es", &es_subj)
                        .await
                        .unwrap()
                    {
                        assert!(
                            !writer_done_r.load(Ordering::Acquire)
                                || reader_store
                                    .has_relationship("p1", "doc", &obj, "es", &es_subj)
                                    .await
                                    .unwrap(),
                            "writer finished without publishing entity set on {obj}"
                        );
                        std::hint::spin_loop();
                    }
                    assert!(!reader_store
                        .get_relation_targets("p1", "doc", &obj, "es")
                        .await
                        .unwrap()
                        .is_empty());
                }
            })
            .unwrap();
        });
    });

    // 2. Concurrent store, delete_relationship, and delete_object_relationships on
    // the exact same object and bucket.
    std::thread::scope(|scope| {
        for t in 0..4usize {
            let store = Arc::clone(&store);
            let actor = did(&format!("contender_{t}"));
            scope.spawn(move || {
                workers::block_on(async {
                    let entity_rel =
                        Relationship::with_entity("doc", "hot", "reader", actor.clone());
                    let wc_rel = Relationship::new("doc", "hot", "reader", Subject::Wildcard);
                    let twc_rel = Relationship::new(
                        "doc",
                        "hot",
                        "reader",
                        Subject::typed_wildcard(format!("type_{t}")),
                    );
                    let es_rel = Relationship::new(
                        "doc",
                        "hot",
                        "reader",
                        Subject::entity_set("group", format!("g_{t}"), "member"),
                    );
                    for i in 0..rounds {
                        store.store_relationship("p1", &entity_rel).await.unwrap();
                        store.store_relationship("p1", &wc_rel).await.unwrap();
                        store.store_relationship("p1", &twc_rel).await.unwrap();
                        store.store_relationship("p1", &es_rel).await.unwrap();
                        let _ = store
                            .check_permission_direct("p1", "doc", "hot", "reader", &actor)
                            .await
                            .unwrap();
                        let _ = store
                            .get_relation_subjects("p1", "doc", "hot", "reader")
                            .await
                            .unwrap();
                        let _ = store
                            .get_relation_targets("p1", "doc", "hot", "reader")
                            .await
                            .unwrap();
                        if i % 3 == 0 {
                            let _ = store.delete_relationship("p1", &entity_rel).await.unwrap();
                            let _ = store.delete_relationship("p1", &wc_rel).await.unwrap();
                        }
                        if i % 7 == 0 {
                            store
                                .delete_object_relationships("p1", "doc", "hot")
                                .await
                                .unwrap();
                        }
                    }
                })
                .unwrap();
            });
        }
    });

    workers::block_on(async {
        store
            .delete_object_relationships("p1", "doc", "hot")
            .await
            .unwrap();
        assert!(store
            .get_relation_subjects("p1", "doc", "hot", "reader")
            .await
            .unwrap()
            .is_empty());
        assert!(store
            .get_relation_targets("p1", "doc", "hot", "reader")
            .await
            .unwrap()
            .is_empty());
        let final_rel = Relationship::with_entity("doc", "hot", "reader", owner.clone());
        store.store_relationship("p1", &final_rel).await.unwrap();
        assert!(store
            .check_permission_direct("p1", "doc", "hot", "reader", &owner)
            .await
            .unwrap());
    })
    .unwrap();
}

#[test]
fn delete_relationship_prunes_empty_buckets_and_object_maps() {
    workers::block_on(async {
        let store = MemoryZanzibarStore::new();
        let alice = did("alice");
        let bob = did("bob");

        // Grant two relations on one object, then delete them one by one and
        // verify intermediate relation pruning and final object-map pruning.
        let r_owner = Relationship::with_entity("doc", "obj_a", "owner", alice.clone());
        let r_reader_a = Relationship::with_entity("doc", "obj_a", "reader", alice.clone());
        let r_reader_b = Relationship::with_entity("doc", "obj_a", "reader", bob.clone());
        let r_reader_wc = Relationship::new("doc", "obj_a", "reader", Subject::Wildcard);
        let r_reader_twc =
            Relationship::new("doc", "obj_a", "reader", Subject::typed_wildcard("user"));
        let r_reader_es = Relationship::new(
            "doc",
            "obj_a",
            "reader",
            Subject::entity_set("group", "g1", "member"),
        );

        for rel in [
            &r_owner,
            &r_reader_a,
            &r_reader_b,
            &r_reader_wc,
            &r_reader_twc,
            &r_reader_es,
        ] {
            store.store_relationship("p1", rel).await.unwrap();
            // Duplicate insert must not inflate SealedCount.
            store.store_relationship("p1", rel).await.unwrap();
        }

        let objects = store.relationships.get("p1").unwrap().get("doc").unwrap();
        assert_eq!(objects.len(), 1);
        assert_eq!(objects.get("obj_a").unwrap().relations.len(), 2);

        // Removing the single tuple in `owner` prunes only the `owner` bucket.
        assert!(store.delete_relationship("p1", &r_owner).await.unwrap());
        assert!(!store.delete_relationship("p1", &r_owner).await.unwrap());
        assert_eq!(objects.len(), 1);
        assert_eq!(objects.get("obj_a").unwrap().relations.len(), 1);
        assert!(objects
            .get("obj_a")
            .unwrap()
            .relations
            .get("owner")
            .is_none());

        // Removing all tuples in `reader` prunes `reader` AND prunes `obj_a` from `objects`.
        for rel in [&r_reader_a, &r_reader_b, &r_reader_wc, &r_reader_twc] {
            assert!(store.delete_relationship("p1", rel).await.unwrap());
            assert_eq!(objects.len(), 1);
        }
        assert!(store.delete_relationship("p1", &r_reader_es).await.unwrap());
        assert_eq!(objects.len(), 0);
        assert!(objects.get("obj_a").is_none());

        // Churn across 500 distinct objects must leave zero entries retained.
        for i in 0..500usize {
            let obj = format!("churn_{i}");
            let rel = match i % 4 {
                0 => Relationship::with_entity("doc", &obj, "owner", alice.clone()),
                1 => Relationship::new("doc", &obj, "reader", Subject::Wildcard),
                2 => Relationship::new("doc", &obj, "reader", Subject::typed_wildcard("user")),
                _ => Relationship::new(
                    "doc",
                    &obj,
                    "parent",
                    Subject::entity_set("folder", "f1", "viewer"),
                ),
            };
            store.store_relationship("p1", &rel).await.unwrap();
            assert!(store.delete_relationship("p1", &rel).await.unwrap());
        }
        assert_eq!(objects.len(), 0);

        // Re-inserting into a previously pruned object works cleanly.
        store.store_relationship("p1", &r_owner).await.unwrap();
        assert_eq!(objects.len(), 1);
        assert!(store
            .check_permission_direct("p1", "doc", "obj_a", "owner", &alice)
            .await
            .unwrap());
    })
    .unwrap();
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn concurrent_store_and_pruning_delete_never_loses_live_insert() {
    let store = Arc::new(MemoryZanzibarStore::new());
    let rounds = 300usize;
    let keepers = 4usize;

    // Contend on the EXACT same `(policy, resource, object, relation)` bucket:
    // churn threads repeatedly insert + delete (driving `1 -> SEALED` pruning of
    // both the RelationBucket and ObjectNode), while keeper threads insert
    // never-deleted subjects that must NEVER be lost into an evicted bucket.
    std::thread::scope(|scope| {
        for c in 0..4usize {
            let store = Arc::clone(&store);
            scope.spawn(move || {
                workers::block_on(async {
                    let rel = match c {
                        0 => Relationship::with_entity("doc", "shared", "reader", did("churn_0")),
                        1 => Relationship::new("doc", "shared", "reader", Subject::Wildcard),
                        2 => Relationship::new(
                            "doc",
                            "shared",
                            "reader",
                            Subject::typed_wildcard("ephemeral"),
                        ),
                        _ => Relationship::new(
                            "doc",
                            "shared",
                            "reader",
                            Subject::entity_set("group", "ephemeral", "member"),
                        ),
                    };
                    for _ in 0..rounds {
                        store.store_relationship("p1", &rel).await.unwrap();
                        // Exercise duplicate-store pin release under contention too.
                        store.store_relationship("p1", &rel).await.unwrap();
                        let _ = store.delete_relationship("p1", &rel).await.unwrap();
                    }
                })
                .unwrap();
            });
        }

        for k in 0..keepers {
            let store = Arc::clone(&store);
            scope.spawn(move || {
                workers::block_on(async {
                    for i in 0..rounds {
                        let actor = did(&format!("keep_{k}_{i}"));
                        let rel =
                            Relationship::with_entity("doc", "shared", "reader", actor.clone());
                        store.store_relationship("p1", &rel).await.unwrap();
                        assert!(store
                            .has_relationship(
                                "p1",
                                "doc",
                                "shared",
                                "reader",
                                &Subject::Entity(actor.clone()),
                            )
                            .await
                            .unwrap());
                    }
                })
                .unwrap();
            });
        }
    });

    // Every keeper entry must still be reachable from the root after all churn completes.
    workers::block_on(async {
        for k in 0..keepers {
            for i in 0..rounds {
                let actor = did(&format!("keep_{k}_{i}"));
                let rel = Relationship::with_entity("doc", "shared", "reader", actor.clone());
                assert!(store
                    .check_permission_direct("p1", "doc", "shared", "reader", &actor)
                    .await
                    .unwrap());
                assert!(store.delete_relationship("p1", &rel).await.unwrap());
            }
        }

        // After removing every keeper entry (and all churn entries were deleted
        // at the end of their loops), the bucket and object node must be pruned.
        let objects = store.relationships.get("p1").unwrap().get("doc").unwrap();
        assert_eq!(objects.len(), 0);
    })
    .unwrap();
}
