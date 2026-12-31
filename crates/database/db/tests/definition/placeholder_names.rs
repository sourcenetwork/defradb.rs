//! A placeholder is exempt from the name rule only as a migration makes one:
//! with no name, and inactive.

use db::database::DB;
use lens::{LensConfig, LensModule};
use storage::RegolithStore;

const HOSTILE: &str = "Notes } Secrets { title";

/// A patch that deactivates a collection and adds a version of it marked as a
/// placeholder, active and named otherwise than by a GraphQL name, needs no
/// block: it is refused as any version of that name is.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_may_not_add_an_active_placeholder_under_a_name_that_is_not_a_graphql_name() {
    workers::block_on(async {
        let context = defra_core::RequestContext::ambient();
        let db = std::sync::Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        db.add_collection(&context, "type Users { name: String }")
            .await
            .unwrap();
        let users = db
            .get_collection("Users")
            .unwrap()
            .unwrap()
            .schema()
            .clone();

        for (name, active) in [(HOSTILE, true), (HOSTILE, false), ("", true)] {
            let mut added = users.clone();
            added.name = name.to_string();
            added.version_id = "v_added".to_string();
            added.is_placeholder = true;
            added.is_active = active;
            let patch = serde_json::json!([
                {"op": "replace", "path": "/Users/IsActive", "value": false},
                {
                    "op": "add",
                    "path": "/v_added",
                    "value": serde_json::to_value(&added).unwrap(),
                },
            ])
            .to_string();
            let error = db
                .patch_collection(&context, &patch, None)
                .await
                .expect_err(name);
            assert!(
                error.to_string().contains(&schema::name_refusal(name)),
                "{name:?} active={active}: {error}"
            );
            assert_eq!(
                db.get_collection("Users")
                    .unwrap()
                    .unwrap()
                    .schema()
                    .version_id,
                users.version_id,
                "nothing was stored"
            );
        }
    })
    .unwrap();
}

/// The placeholder a migration makes has no name and is inactive, so a patch
/// that gives it a name and activates it is held to the name rule.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_patch_may_not_activate_a_migration_placeholder_under_a_name_that_is_not_a_graphql_name() {
    workers::block_on(async {
        let context = defra_core::RequestContext::ambient();
        let db = std::sync::Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let config = LensConfig::new(
            "missing-src",
            "missing-dst",
            LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
        );
        db.set_migration(config, None).await.unwrap();
        let stored = |id: &str| {
            let id = id.to_string();
            let db = &db;
            async move {
                db.get_all_collection_versions()
                    .await
                    .unwrap()
                    .into_iter()
                    .find(|version| version.version_id == id)
                    .unwrap()
            }
        };
        let before = stored("missing-dst").await;
        assert!(before.is_placeholder && !before.is_active && before.name.is_empty());

        for name in [HOSTILE, ""] {
            let patch = serde_json::json!([
                {"op": "replace", "path": "/missing-dst/Name", "value": name},
                {"op": "replace", "path": "/missing-dst/IsActive", "value": true},
            ])
            .to_string();
            let error = db
                .patch_collection(&context, &patch, None)
                .await
                .expect_err(name);
            assert!(
                error.to_string().contains(&schema::name_refusal(name)),
                "{name:?}: {error}"
            );
            assert_eq!(stored("missing-dst").await, before, "{name:?}");
        }
    })
    .unwrap();
}

/// Activating the placeholder a migration made, which has no name, stores
/// nothing: an active version is named by a GraphQL name.
#[test]
#[mantra_macros::req_test("go.collection_version.patch.add_field.validation")]
fn a_migration_placeholder_is_not_activated_while_it_has_no_graphql_name() {
    workers::block_on(async {
        let db = std::sync::Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
        let config = LensConfig::new(
            "missing-src",
            "missing-dst",
            LensModule::from_bytes(b"\0asm\x01\0\0\0".to_vec()),
        );
        db.set_migration(config, None).await.unwrap();
        let stored = || async {
            db.get_all_collection_versions()
                .await
                .unwrap()
                .into_iter()
                .find(|version| version.version_id == "missing-dst")
                .unwrap()
        };
        let before = stored().await;

        let error = db
            .set_active_collection_version("missing-dst")
            .await
            .expect_err("a nameless version is not activated");
        assert!(
            error.to_string().contains(&schema::name_refusal("")),
            "{error}"
        );
        assert_eq!(stored().await, before);
    })
    .unwrap();
}
