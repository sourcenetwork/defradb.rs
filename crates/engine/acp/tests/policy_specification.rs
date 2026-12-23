use std::sync::Arc;

use acp::{
    policy_yaml::{build_policy, parse_policy_yaml},
    MemoryZanzibarStore, PermissionEngine, Policy, Relationship, ZanzibarStore,
};
use identity::Did;

const DEFINITION: &str = "name: files\nresources:\n  - name: file\n    relations:\n      - name: reader\n        types: [actor]\n      - name: writer\n        types: [actor]\n    permissions:\n      - name: read\n        expr: reader - writer\n      - name: update\n        expr: writer\n      - name: delete\n";

#[test]
fn defra_requires_read_update_and_delete_permissions() {
    for missing in ["read", "update", "delete"] {
        let definition = format!("spec: defra\n{DEFINITION}").replace(
            &format!("      - name: {missing}\n"),
            "      - name: other\n",
        );
        let error = build_policy(&parse_policy_yaml(&definition).unwrap(), 1).unwrap_err();
        assert!(
            error.to_string().contains(&format!(
                "resource `file`: specification Defra requires the permission `{missing}`"
            )),
            "{error}"
        );
        assert!(build_policy(
            &parse_policy_yaml(&definition.replace("spec: defra\n", "")).unwrap(),
            1
        )
        .is_ok());
    }
}

/// `spec: defra` changes no permission: `update` implies `read` under every
/// policy, and Go's `write` is not one of its permissions.
#[test]
fn defra_changes_no_permission_after_record_roundtrip() {
    workers::block_on(async {
        let writer = Did::new("did:key:writer").unwrap();
        let stranger = Did::new("did:key:stranger").unwrap();
        for spec in ["none", "defra", "DeFrA"] {
            let definition = format!("spec: {spec}\n{DEFINITION}");
            let built = build_policy(&parse_policy_yaml(&definition).unwrap(), 1).unwrap();
            let encoded = serde_json::to_value(&built).unwrap();
            if spec == "none" {
                assert!(encoded.get("specification").is_none());
            } else {
                assert_eq!(encoded["specification"], "defra");
            }
            let policy: Policy = serde_json::from_value(encoded).unwrap();
            let store = Arc::new(MemoryZanzibarStore::new());
            store
                .store_relationship(
                    &policy.id,
                    &Relationship::with_entity("file", "report", "writer", writer.clone()),
                )
                .await
                .unwrap();
            let mut engine = PermissionEngine::new(store);
            engine.add_policy(&policy);
            for permission in ["update", "read"] {
                assert!(engine
                    .check(&policy.id, "file", "report", permission, &writer)
                    .await
                    .unwrap());
                assert!(!engine
                    .check(&policy.id, "file", "report", permission, &stranger)
                    .await
                    .unwrap());
            }
        }
    })
    .unwrap()
}

#[test]
fn unknown_specification_is_rejected() {
    assert!(parse_policy_yaml(&format!("spec: defar\n{DEFINITION}")).is_err());
}
