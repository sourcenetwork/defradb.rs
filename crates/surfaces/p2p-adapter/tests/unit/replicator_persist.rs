use super::*;
use storage::{backends::RegolithStore, stores::Peerstore};

const PEER: &str = "peer";

fn store() -> Peerstore<RegolithStore> {
    Peerstore::new(std::sync::Arc::new(RegolithStore::in_memory().unwrap()))
}

fn ids(names: &[&str]) -> Vec<String> {
    names.iter().map(ToString::to_string).collect()
}

async fn remove(
    store: &Peerstore<RegolithStore>,
    removed: &[&str],
) -> storage::corekv::Result<storage::stores::peerstore::ReplicatorRemoval> {
    store
        .remove_replicator_collections(PEER, false, removal_rewrite(ids(removed)))
        .await
}

async fn stored(store: &Peerstore<RegolithStore>) -> p2p::ReplicatorInfo {
    let bytes = store.get_replicator(PEER).await.unwrap().unwrap();
    p2p::ReplicatorInfo::from_bytes(&bytes).unwrap()
}

#[test]
fn a_narrowed_record_never_gains_a_collection() {
    let stored = p2p::ReplicatorInfo::from_raw(PEER.into(), ids(&["users"]), Vec::new());

    let narrowed = narrowed(stored, &ids(&["articles", "chunks"]));

    assert_eq!(narrowed.collections, ids(&["users"]));
}

#[nuclei::test]
async fn a_collection_added_while_a_removal_runs_stays_on_disk() {
    let store = store();
    // `notes` came from an add that committed before the removal read the row.
    let info = p2p::ReplicatorInfo::from_raw(
        PEER.into(),
        ids(&["users", "articles", "notes"]),
        Vec::new(),
    );
    store
        .create_replicator(PEER, &info.to_bytes().unwrap())
        .await
        .unwrap();

    let removal = remove(&store, &["articles"]).await.unwrap();

    assert_eq!(stored(&store).await.collections, ids(&["users", "notes"]));
    let returned = p2p::ReplicatorInfo::from_bytes(&removal.bytes.unwrap()).unwrap();
    assert_eq!(returned.collections, ids(&["users", "notes"]));
}

#[nuclei::test]
async fn a_peer_with_no_stored_record_gets_none() {
    let store = store();

    let removal = remove(&store, &["users"]).await.unwrap();

    assert!(removal.bytes.is_none());
    assert!(store.get_replicator(PEER).await.unwrap().is_none());
}

#[nuclei::test]
async fn an_unreadable_record_is_left_as_it_is() {
    let store = store();
    store
        .create_replicator(PEER, b"not a record")
        .await
        .unwrap();

    assert!(remove(&store, &[]).await.is_err());

    let bytes = store.get_replicator(PEER).await.unwrap().unwrap();
    assert_eq!(bytes.as_ref(), b"not a record");
}

#[nuclei::test]
async fn a_narrowed_record_takes_a_new_incarnation() {
    let store = store();
    let info = p2p::ReplicatorInfo::from_raw(PEER.into(), ids(&["users", "notes"]), Vec::new());
    store
        .create_replicator(PEER, &info.to_bytes().unwrap())
        .await
        .unwrap();
    let before = store.get_replicator_incarnation(PEER).await.unwrap();

    let removal = remove(&store, &["users"]).await.unwrap();

    assert_eq!(stored(&store).await.collections, ids(&["notes"]));
    let after = store.get_replicator_incarnation(PEER).await.unwrap();
    assert!(after > before);
    assert_eq!(Some(removal.incarnation), after);
}

#[nuclei::test]
async fn removing_the_last_collection_deletes_the_record() {
    let store = store();
    let info = p2p::ReplicatorInfo::from_raw(PEER.into(), ids(&["users"]), Vec::new());
    store
        .create_replicator(PEER, &info.to_bytes().unwrap())
        .await
        .unwrap();

    let removal = remove(&store, &["users"]).await.unwrap();

    assert!(removal.bytes.is_none());
    assert!(store.get_replicator(PEER).await.unwrap().is_none());
}

#[nuclei::test]
async fn a_removal_that_drops_nothing_keeps_the_incarnation() {
    let store = store();
    let info = p2p::ReplicatorInfo::from_raw(PEER.into(), ids(&["users", "notes"]), Vec::new());
    store
        .create_replicator(PEER, &info.to_bytes().unwrap())
        .await
        .unwrap();
    let before = store.get_replicator_incarnation(PEER).await.unwrap();

    let removal = remove(&store, &["articles"]).await.unwrap();

    assert_eq!(stored(&store).await, info);
    assert_eq!(
        store.get_replicator_incarnation(PEER).await.unwrap(),
        before
    );
    assert_eq!(Some(removal.incarnation), before);
}
