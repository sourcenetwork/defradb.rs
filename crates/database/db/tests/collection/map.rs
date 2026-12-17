//! The process-wide collection cache, keyed by collection ID with a name index
//! and a version index kept beside it.

use db::collection::Collection;
use db::{Cached, CollectionMap};
use schema::{CollectionVersion, FieldDescription, FieldKind};

fn version(name: &str, collection_id: &str, version_id: &str) -> Collection {
    Collection::new(
        CollectionVersion::new(
            name,
            version_id,
            collection_id,
            vec![FieldDescription::new(
                "1",
                "_docID",
                FieldKind::doc_id(),
                schema::CType::LwwRegister,
            )],
        ),
        crdt::Crdts::default(),
    )
}

fn placeholder(name: &str, collection_id: &str, version_id: &str) -> Collection {
    let mut schema = version(name, collection_id, version_id).schema().clone();
    schema.is_placeholder = true;
    Collection::new(schema, crdt::Crdts::default())
}

/// Every lookup the cache offers reaches `collection_id`, and nothing else does.
fn assert_resolves(map: &CollectionMap, name: &str, collection_id: &str, version_id: &str) {
    let ids = |found: Option<&Collection>| found.map(|c| c.collection_id().to_string());
    assert_eq!(
        ids(map.get(name)),
        Some(collection_id.to_string()),
        "by name"
    );
    assert_eq!(
        ids(map.by_id(collection_id)),
        Some(collection_id.to_string()),
        "by id"
    );
    assert_eq!(
        ids(map.by_version(version_id)),
        Some(collection_id.to_string()),
        "by version"
    );
}

#[test]
fn a_put_collection_resolves_by_name_id_and_version() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));

    assert_resolves(&map, "Agent", "col-agent", "v1");
    assert_eq!(map.len(), 1);
    assert_eq!(map.names().collect::<Vec<_>>(), vec!["Agent"]);
}

#[test]
fn removing_either_spelling_clears_all_names_owned_by_the_collection() {
    for name in ["Old", "New"] {
        let mut map = CollectionMap::default();
        map.put_named("Old", version("New", "col-agent", "v1"));
        assert_eq!(map.offer(version("New", "col-agent", "v1")), Cached::Taken);
        map.put(version("Other", "col-other", "v2"));
        assert_resolves(&map, "Old", "col-agent", "v1");
        assert_resolves(&map, "New", "col-agent", "v1");

        assert_eq!(map.remove(name).unwrap().collection_id(), "col-agent");
        assert_eq!(map.names().collect::<Vec<_>>(), vec!["Other"]);
        assert!(!map.contains_name("New") && !map.contains_name("Old"));
        assert!(map.by_version("v1").is_none());
        assert!(map.by_id("col-agent").is_none());
        assert_resolves(&map, "Other", "col-other", "v2");
    }
}

#[test]
fn a_new_version_replaces_the_old_one_in_every_index() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));
    map.put(version("Agent", "col-agent", "v2"));

    assert_resolves(&map, "Agent", "col-agent", "v2");
    assert!(
        map.by_version("v1").is_none(),
        "a superseded version is no longer cached"
    );
    assert_eq!(map.len(), 1);
}

#[test]
fn offering_a_different_collection_for_a_held_name_leaves_it_alone() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));

    let outcome = map.offer(version("Agent", "col-peer", "p1"));

    assert_eq!(outcome, Cached::NameHeldByAnother);
    assert_resolves(&map, "Agent", "col-agent", "v1");
    assert!(map.by_id("col-peer").is_none());
    assert!(map.by_version("p1").is_none());
    assert_eq!(map.len(), 1);
}

#[test]
fn offering_takes_a_free_name_the_same_collection_or_a_placeholder() {
    let mut map = CollectionMap::default();

    assert_eq!(
        map.offer(version("Agent", "col-agent", "v1")),
        Cached::Taken
    );
    assert_resolves(&map, "Agent", "col-agent", "v1");

    assert_eq!(
        map.offer(version("Agent", "col-agent", "v2")),
        Cached::Taken
    );
    assert_resolves(&map, "Agent", "col-agent", "v2");

    map.put(placeholder("Ledger", "col-stand-in", "s1"));
    assert_eq!(
        map.offer(version("Ledger", "col-ledger", "l1")),
        Cached::Taken
    );
    assert_resolves(&map, "Ledger", "col-ledger", "l1");
    assert!(
        map.by_id("col-stand-in").is_some(),
        "the placeholder keeps its entry, reachable by id and version; only \
         the name moved, since deleting another id is offer's refusal to make, \
         never a side effect of taking a name"
    );
}

/// `put` is for a version this node committed as current, so it takes the
/// name outright. The displaced collection keeps its entry — reachable by id
/// and version, no longer by name — rather than being deleted: losing a name
/// collision must never cost a collection its data.
#[test]
fn putting_a_different_collection_takes_the_name_not_the_entry() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-peer", "p1"));

    map.put(version("Agent", "col-agent", "v1"));

    assert_resolves(&map, "Agent", "col-agent", "v1");
    assert!(
        map.by_id("col-peer").is_some(),
        "the displaced collection keeps its entry"
    );
    assert!(map.by_version("p1").is_some());
    assert_eq!(map.len(), 2);
}

/// A rename moves this collection's name and leaves the old spelling behind
/// for whoever holds it next: an entry is reachable by exactly one name.
#[test]
fn putting_under_a_new_name_drops_the_collections_previous_name() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));

    map.put(version("Renamed", "col-agent", "v2"));

    assert_resolves(&map, "Renamed", "col-agent", "v2");
    assert!(
        map.get("Agent").is_none(),
        "the old name no longer reaches the renamed collection"
    );
    assert_eq!(map.names().collect::<Vec<_>>(), vec!["Renamed"]);
}

/// `put_named` caches a definition under the registered lookup name, which a
/// placeholder rename has not moved onto the schema itself yet.
#[test]
fn putting_named_caches_under_the_registered_name() {
    let mut map = CollectionMap::default();
    let schema = version("NewName", "col-agent", "v1");
    map.put_named("OldName", schema);

    assert_resolves(&map, "OldName", "col-agent", "v1");
    assert!(
        map.get("NewName").is_none(),
        "the schema's own name is not registered yet"
    );
    assert_eq!(map.names().collect::<Vec<_>>(), vec!["OldName"]);
}

#[test]
fn removing_a_name_clears_every_index() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));

    let removed = map.remove("Agent").expect("present");

    assert_eq!(removed.collection_id(), "col-agent");
    assert!(map.get("Agent").is_none());
    assert!(map.by_id("col-agent").is_none());
    assert!(map.by_version("v1").is_none());
    assert!(map.is_empty());
}

/// Validation refuses to rename a collection unless it is a placeholder, so a
/// placeholder being defined is the rename that reaches the cache. The entry
/// moves to its new name; the old name no longer reaches anything.
#[test]
fn a_collection_under_a_new_name_moves_rather_than_answering_to_both() {
    let mut map = CollectionMap::default();
    map.put(placeholder("Draft", "col-agent", "v1"));

    map.put(version("Agent", "col-agent", "v2"));

    assert_resolves(&map, "Agent", "col-agent", "v2");
    assert!(map.get("Draft").is_none());
    assert_eq!(map.len(), 1);
    assert_eq!(map.names().collect::<Vec<_>>(), vec!["Agent"]);
}

#[test]
fn iteration_and_snapshots_see_each_collection_once_under_its_name() {
    let mut map = CollectionMap::default();
    map.put(version("Agent", "col-agent", "v1"));
    map.put(version("Ledger", "col-ledger", "l1"));
    let _ = map.offer(version("Agent", "col-peer", "p1"));

    let mut named: Vec<_> = map
        .iter()
        .map(|(name, c)| (name.clone(), c.collection_id().to_string()))
        .collect();
    named.sort();
    assert_eq!(
        named,
        vec![
            ("Agent".to_string(), "col-agent".to_string()),
            ("Ledger".to_string(), "col-ledger".to_string()),
        ]
    );
    assert_eq!(map.values().count(), 2);
    assert_eq!(map.by_name().len(), 2);
}

fn rooted(name: &str, collection_id: &str, root_id: u32, chunk_of: bool) -> Collection {
    let mut schema = version(name, collection_id, &format!("{collection_id}-v1"))
        .schema()
        .clone();
    schema.root_id = root_id;
    if chunk_of {
        schema.chunk_of = Some(schema::ChunkSource {
            collection: "Article".into(),
            field_name: "body".into(),
        });
    }
    Collection::new(schema, crdt::Crdts::default())
}

#[test]
fn a_collection_is_found_by_its_root_id_until_removed() {
    let mut map = CollectionMap::default();
    map.put(rooted("Agent", "col-agent", 7, false));
    map.put(rooted("Ledger", "col-ledger", 8, false));

    assert_eq!(map.by_root_id(7).map(|c| c.name()), Some("Agent"));
    assert_eq!(map.by_root_id(8).map(|c| c.name()), Some("Ledger"));
    assert!(map.by_root_id(9).is_none());

    map.remove("Agent");
    assert!(map.by_root_id(7).is_none());
    assert_eq!(map.by_root_id(8).map(|c| c.name()), Some("Ledger"));
}

#[test]
fn the_map_knows_whether_any_collection_is_a_chunk_collection() {
    let mut map = CollectionMap::default();
    map.put(rooted("Article", "col-article", 1, false));
    assert!(!map.has_chunk_collections());

    map.put(rooted("Article__body_chunk", "col-chunks", 2, true));
    assert!(map.has_chunk_collections());

    map.remove("Article__body_chunk");
    assert!(!map.has_chunk_collections());
}

#[test]
fn a_replacing_put_moves_the_root_id_and_counts_the_chunk_collection_once() {
    let mut map = CollectionMap::default();
    map.put(rooted("Article__body_chunk", "col-chunks", 2, true));
    map.put(rooted("Article__body_chunk", "col-chunks", 3, true));

    assert!(map.by_root_id(2).is_none());
    assert_eq!(
        map.by_root_id(3).map(|c| c.name()),
        Some("Article__body_chunk")
    );
    map.remove("Article__body_chunk");
    assert!(!map.has_chunk_collections());
}

#[test]
fn removing_a_collection_keeps_the_root_id_another_now_holds() {
    let mut map = CollectionMap::default();
    map.put(rooted("Old", "col-old", 5, false));
    map.put(rooted("New", "col-new", 5, false));

    map.remove("Old");

    assert_eq!(map.by_root_id(5).map(|c| c.name()), Some("New"));
}
