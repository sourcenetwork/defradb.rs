//! A new collection is hashed beside kept ones as it is on its own.

use rapidhash::RapidHashMap;
use schema::{CollectionVersion, KeptCollections};

use super::{parse_sdl, parse_sdl_with_known_collections, SdlParser};

/// The collections of `sdl`, stored under IDs no SDL parses to.
fn stored(sdl: &str) -> Vec<CollectionVersion> {
    let mut collections = parse_sdl(sdl).unwrap();
    for (i, collection) in collections.iter_mut().enumerate() {
        let patched = parse_sdl(&format!("type Patched{i} {{ field: String }}"))
            .unwrap()
            .remove(0);
        collection.collection_id = patched.collection_id;
    }
    collections
}

fn known(stored: &[CollectionVersion]) -> RapidHashMap<String, String> {
    stored
        .iter()
        .map(|c| (c.name.clone(), c.collection_id.clone()))
        .collect()
}

fn assert_beside_is_alone(stored: &[CollectionVersion], kept: &str, new: &str) {
    let alone = parse_sdl_with_known_collections(new, known(stored)).unwrap();
    let beside = SdlParser::new(&format!("{kept} {new}"))
        .with_known_collections(known(stored))
        .with_kept_collections(KeptCollections::of(stored))
        .parse()
        .unwrap();
    for own in alone {
        let added = beside.iter().find(|c| c.name == own.name).unwrap();
        assert_eq!(added.collection_id, own.collection_id, "{kept} + {new}");
        assert_eq!(added.version_id, own.version_id, "{kept} + {new}");
        assert_eq!(added.fields, own.fields, "{kept} + {new}");
    }
}

#[test]
fn whatever_the_kept_names_and_relations_are() {
    for (kept, new) in [
        (
            "type AuthorContact { email: String }",
            "type Author { name: String contact: AuthorContact }",
        ),
        (
            "type Zone { label: String }",
            "type Auth { token: String zone: Zone } type Author { name: String }",
        ),
        (
            "type User { boss: User @primary minion: User }",
            "type Book { owner: User }",
        ),
    ] {
        assert_beside_is_alone(&stored(kept), kept, new);
    }
}

#[test]
fn behind_kept_collections_that_form_a_cycle() {
    let kept = r#"type A { b: B @relation(name: "x") } type B { a: A @relation(name: "y") }"#;
    assert_beside_is_alone(
        &stored(kept),
        kept,
        "type Aa { a: A b: B } type Bb { aa: Aa }",
    );
}

#[test]
fn in_a_cycle_with_a_kept_collection() {
    let both = r#"type A { b: B @relation(name: "x") } type B { a: A @relation(name: "y") }"#;
    let stored: Vec<_> = stored(both).into_iter().filter(|c| c.name == "A").collect();
    assert_beside_is_alone(
        &stored,
        r#"type A { b: B @relation(name: "x") }"#,
        r#"type B { a: A @relation(name: "y") }"#,
    );
}
