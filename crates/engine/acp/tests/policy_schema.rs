use std::sync::Arc;

use acp::{
    policy_text::checked, policy_yaml::build_policy, MemoryZanzibarStore, PermissionEngine, Policy,
    Relationship, Subject, ZanzibarStore,
};
use identity::Did;

const POLICY: &str = "name: files\ndescription: documents\nmeta:\n  description: user metadata\nresources:\n  - name: team\n    relations:\n      - name: member\n        doc: delegated members\n        types: [actor]\n  - name: file\n    description: stored files\n    relations:\n      - name: reader\n        doc: reader grants\n        types: [actor, team->member]\n    permissions:\n      - name: read\n        doc: read files\n        expr: reader\n      - name: share\n        doc: read files\n        expr: reader\n      - name: decrypt\n        doc: read files\n        expr: reader\n";

#[test]
fn metadata_and_userset_subjects_survive_policy_roundtrip() {
    workers::block_on(async {
        let built = build_policy(&checked(POLICY).unwrap(), 1).unwrap();
        let policy: Policy = serde_json::from_slice(&serde_json::to_vec(&built).unwrap()).unwrap();
        assert_eq!(policy.description, "documents");
        assert_eq!(policy.attributes["description"], "user metadata");
        assert_eq!(
            policy.get_resource("file").unwrap().description,
            "stored files"
        );
        assert_eq!(
            policy.get_relation("file", "read").unwrap().description,
            "read files"
        );
        assert_eq!(
            policy.get_relation("team", "member").unwrap().description,
            "delegated members"
        );
        let alice = Did::new("did:key:alice").unwrap();
        let bob = Did::new("did:key:bob").unwrap();
        let store = Arc::new(MemoryZanzibarStore::new());
        let roles = [
            Relationship::with_entity("team", "crew", "member", alice.clone()),
            Relationship::new(
                "file",
                "report",
                "reader",
                Subject::entity_set("team", "crew", "member"),
            ),
            Relationship::new(
                "file",
                "direct",
                "reader",
                Subject::entity_set("actor", bob.as_str(), ""),
            ),
        ];
        for relationship in roles {
            relationship.validate(&policy).unwrap();
            store
                .store_relationship(&policy.id, &relationship)
                .await
                .unwrap();
        }
        let mut engine = PermissionEngine::new(store);
        engine.add_policy(&policy);
        assert!(engine
            .check(&policy.id, "file", "report", "read", &alice)
            .await
            .unwrap());
        assert!(!engine
            .check(&policy.id, "file", "report", "read", &bob)
            .await
            .unwrap());
        assert!(engine
            .check(&policy.id, "file", "direct", "read", &bob)
            .await
            .unwrap());
        assert!(!engine
            .check(&policy.id, "file", "direct", "read", &alice)
            .await
            .unwrap());
    })
    .unwrap()
}

#[test]
fn cross_object_owner_is_a_valid_permission_target() {
    let parsed = checked("name: files\nresources:\n  - name: file\n    relations:\n      - name: parent\n        types: [file]\n    permissions:\n      - name: read\n        expr: parent->owner\n      - name: share\n        expr: parent->owner\n      - name: decrypt\n        expr: parent->owner\n").unwrap();
    build_policy(&parsed, 1).unwrap();
}

#[test]
fn metadata_serialization_has_a_stable_key_order() {
    let policy = build_policy(
        &checked("name: files\nmeta:\n  z: last\n  a: first\n").unwrap(),
        1,
    )
    .unwrap();
    assert_eq!(
        serde_json::to_string(&policy.attributes).unwrap(),
        r#"{"a":"first","z":"last"}"#
    );
}
