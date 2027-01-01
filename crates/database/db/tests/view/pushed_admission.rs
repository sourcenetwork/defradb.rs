//! Pushed versions admitted on a view-only peer, without the network
//! (`defra.view.sync.admission`, `defra.view.sync.merge.head_choice`,
//! `proofs/tla/ViewPush.tla`): competing versions of a group serve the same
//! one whichever arrives first, and a version pushed with its header alone is
//! staged, never served until every item is local, then admitted whole.

use std::sync::Arc;

use db::{AutoCommitMutator, CollectionSelector, TakenVersion, DB};
use document::Document;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use storage::RegolithStore;
use views::single::{choose_head, Head};
use views::sync::{Admitted, ReceivedVersion, StagedItem, StagedMarker};

use super::pull::{fetch, served, Untouched, USERS};

/// A producer of the view that holds `John`, renamed to `name` after the
/// view's first build and refreshed, so its group's version follows the
/// first one.
pub(super) async fn producer(name: &str) -> (Arc<DB>, CollectionVersion) {
    let (db, view, _) = producer_of(name).await;
    (db, view)
}

/// [`producer`] with the document it holds.
async fn producer_of(name: &str) -> (Arc<DB>, CollectionVersion, Document) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mut doc = Document::new(schema);
    doc.set("name", "John").unwrap();
    let mutator = AutoCommitMutator::new(Arc::clone(&db));
    let mut doc = mutator.create("Users", doc).await.unwrap().document;
    let view = db::DbTransactionRegistry::new(Arc::clone(&db))
        .add_view(
            &defra_core::RequestContext::ambient(),
            "Users { name }",
            "type UserView @storage(mode: Materialized) { name: String }",
            None,
            query::QueryLimits::default(),
        )
        .await
        .unwrap()
        .remove(0);
    rename(&db, &mut doc, name).await;
    (db, view, doc)
}

/// A view-only peer whose switch completed: the generation it filled is
/// the one it serves, and it takes other nodes' versions into it.
pub(super) async fn view_only_peer() -> (Arc<DB>, CollectionVersion) {
    let (db, view) = super::pull::view_only_peer().await;
    let txn = db.new_txn(false).await.unwrap();
    let headstore = txn.headstore().unwrap();
    let mut record = views::generation::read_record(&headstore, view.root_id)
        .await
        .unwrap();
    record.serving = record.building.take();
    views::generation::write_record(&headstore, view.root_id, &record)
        .await
        .unwrap();
    drop(headstore);
    txn.commit().await.unwrap();
    (db, view)
}

/// The one version `from` serves of its one group, as a push carries it.
pub(super) async fn pushed(from: &DB, view: &CollectionVersion) -> ReceivedVersion {
    let (peer, _) = view_only_peer().await;
    let fetched = fetch(from, &peer, view, Untouched).await;
    assert!(fetched.refused.is_empty(), "{:?}", fetched.refused);
    let mut versions = fetched.versions;
    assert_eq!(versions.len(), 1);
    versions.remove(0)
}

async fn admit(into: &Arc<DB>, view: &CollectionVersion, version: &ReceivedVersion) -> Admitted {
    into.admit_view_versions(
        view.root_id,
        version.header.view.to_string(),
        Arc::new(vec![version.clone()]),
        Arc::new(Vec::new()),
    )
    .await
    .unwrap()
    .remove(0)
}

fn head(version: &ReceivedVersion) -> Head {
    Head {
        cid: version.header_cid,
        priority: version.header.priority,
        root: version.header.root,
    }
}

#[test]
#[mantra_macros::req_test("defra.view.sync.merge.head_choice")]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
fn two_producers_versions_serve_the_same_one_whichever_arrives_first() {
    workers::block_on(async {
        let (jon, view) = producer("Jon").await;
        let (johnny, _) = producer("Johnny").await;
        let first = pushed(&jon, &view).await;
        let second = pushed(&johnny, &view).await;
        assert_eq!(first.header.priority, second.header.priority);
        assert_ne!(first.header_cid, second.header_cid);
        let heads = [head(&first), head(&second)];
        let winner = choose_head(&heads).unwrap().cid;
        let expected = if winner == first.header_cid {
            ["Jon"]
        } else {
            ["Johnny"]
        };

        let (one, _) = view_only_peer().await;
        assert_eq!(admit(&one, &view, &first).await, Admitted::New);
        assert_eq!(served(&one, &view).await, ["Jon"]);
        assert_eq!(admit(&one, &view, &second).await, Admitted::New);

        let (other, _) = view_only_peer().await;
        assert_eq!(admit(&other, &view, &second).await, Admitted::New);
        assert_eq!(served(&other, &view).await, ["Johnny"]);
        assert_eq!(admit(&other, &view, &first).await, Admitted::New);

        assert_eq!(served(&one, &view).await, expected);
        assert_eq!(served(&other, &view).await, expected);
        assert_eq!(
            admit(&one, &view, &first).await,
            Admitted::Superseded,
            "a head already held is taken again as held"
        );
        assert_eq!(served(&one, &view).await, expected);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
#[mantra_macros::req_test("defra.view.sync.push.large_version")]
fn a_staged_version_is_not_served_until_every_item_is_local() {
    workers::block_on(async {
        let (producer, view) = producer("Jon").await;
        let version = pushed(&producer, &view).await;
        let (peer, _) = view_only_peer().await;
        let marker = StagedMarker {
            collection: view.collection_id.clone(),
            peer: "pusher".into(),
            direct: true,
            header: version.header_bytes.clone(),
        };
        assert_eq!(
            peer.stage_view_version(
                view.root_id,
                version.header_cid,
                version.header.clone(),
                marker.clone(),
                Vec::new(),
            )
            .await
            .unwrap(),
            TakenVersion::Staged
        );
        let staged = peer
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .expect("the version is staged");
        assert_eq!(staged.marker, marker);
        let sender = peer.view_staged_sender(view.root_id, version.header_cid);
        assert_eq!(sender.await.unwrap(), Some(marker.peer.clone()));
        assert!(!staged.is_whole());
        assert_eq!(staged.next_index(), 0);
        assert!(
            served(&peer, &view).await.is_empty(),
            "a staged version is not served"
        );
        assert_eq!(peer.view_staged_markers().await.unwrap().len(), 1);

        let page = producer
            .view_group_page(&view.collection_id, version.grouping_id, 0, 1 << 20)
            .await
            .unwrap()
            .expect("the producer serves the group");
        assert_eq!(page.header, version.header_cid);
        assert_eq!(page.next, None);
        let wrong_index = views::sync::check_staged_page(
            &version.header_cid,
            &version.header,
            1,
            page.items.clone(),
        );
        assert!(
            wrong_index.is_err(),
            "an item sent for another index is refused"
        );
        let items =
            views::sync::check_staged_page(&version.header_cid, &version.header, 0, page.items)
                .unwrap();
        assert!(peer
            .record_view_staged_items(view.root_id, version.header_cid, items)
            .await
            .unwrap());
        let staged = peer
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .unwrap();
        assert!(staged.is_whole(), "every item is local");
        assert_eq!(
            staged.items.values().copied().collect::<Vec<_>>(),
            cids(&version)
        );
        assert!(served(&peer, &view).await.is_empty());

        assert_eq!(
            peer.admit_view_staged(staged, Vec::new()).await.unwrap(),
            Some(Admitted::New)
        );
        assert_eq!(served(&peer, &view).await, ["Jon"]);
        assert!(
            peer.view_staged_markers().await.unwrap().is_empty(),
            "admission deletes the marker and its items"
        );
        let sender = peer.view_staged_sender(view.root_id, version.header_cid);
        assert_eq!(sender.await.unwrap(), None);
        assert_eq!(
            peer.stage_view_version(
                view.root_id,
                version.header_cid,
                version.header.clone(),
                marker,
                Vec::new(),
            )
            .await
            .unwrap(),
            TakenVersion::Held,
            "a version held already is not staged again"
        );
    })
    .unwrap();
}

/// The CIDs of `version`'s items, by output index.
fn cids(version: &ReceivedVersion) -> Vec<cid::Cid> {
    version.items.iter().map(|(cid, _)| *cid).collect()
}

fn marker_of(view: &CollectionVersion, version: &ReceivedVersion) -> StagedMarker {
    StagedMarker {
        collection: view.collection_id.clone(),
        peer: "pusher".into(),
        direct: true,
        header: version.header_bytes.clone(),
    }
}

async fn take(peer: &Arc<DB>, view: &CollectionVersion, version: &ReceivedVersion) -> TakenVersion {
    peer.take_pushed_version(view.root_id, version.clone(), marker_of(view, version))
        .await
        .unwrap()
}

/// `db` renames its user `doc` to `name` and refreshes, writing the group's
/// next version.
async fn rename(db: &Arc<DB>, doc: &mut Document, name: &str) {
    doc.set("name", name).unwrap();
    *doc = AutoCommitMutator::new(Arc::clone(db))
        .update(
            "Users",
            doc.clone(),
            ["name".to_string()].into_iter().collect(),
        )
        .await
        .unwrap()
        .document;
    db.refresh_views(CollectionSelector::default())
        .await
        .unwrap();
}

/// A version pushed whole is admitted at once when the version it follows is
/// held; when one between them is missing it is staged with every item, not
/// served, and nothing needs fetching for it but that history.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.large_version")]
#[mantra_macros::req_test("defra.view.sync.admission.ancestry_fetch")]
fn a_whole_push_is_staged_only_when_its_history_is_missing() {
    workers::block_on(async {
        let (producer, view, mut doc) = producer_of("Jon").await;
        let first = pushed(&producer, &view).await;
        rename(&producer, &mut doc, "Jonny").await;
        let second = pushed(&producer, &view).await;
        rename(&producer, &mut doc, "Jonathan").await;
        let third = pushed(&producer, &view).await;

        let (follows, _) = view_only_peer().await;
        assert_eq!(take(&follows, &view, &first).await, TakenVersion::Held);
        assert_eq!(take(&follows, &view, &second).await, TakenVersion::Held);
        assert_eq!(take(&follows, &view, &third).await, TakenVersion::Held);
        assert_eq!(served(&follows, &view).await, ["Jonathan"]);
        assert!(follows.view_staged_markers().await.unwrap().is_empty());

        let (lags, _) = view_only_peer().await;
        assert_eq!(take(&lags, &view, &first).await, TakenVersion::Held);
        assert_eq!(take(&lags, &view, &third).await, TakenVersion::Staged);
        assert_eq!(served(&lags, &view).await, ["Jon"]);
        let staged = lags
            .view_staged(view.root_id, third.header_cid)
            .await
            .unwrap()
            .expect("the version is staged");
        assert!(staged.is_whole());
        assert_eq!(
            staged.items.values().copied().collect::<Vec<_>>(),
            cids(&third)
        );

        let history = vec![(second.header_cid, second.header_bytes.clone())];
        assert_eq!(
            lags.admit_view_staged(staged, history).await.unwrap(),
            Some(Admitted::New)
        );
        assert_eq!(served(&lags, &view).await, ["Jonathan"]);
        assert!(lags.view_staged_markers().await.unwrap().is_empty());
    })
    .unwrap();
}

/// A push judged before the source gained a policy, and taken after it, is
/// neither admitted nor staged, and is not reported as taken.
#[test]
#[mantra_macros::req_test("defra.view.sync.push.refusal")]
fn a_version_a_policy_refuses_meanwhile_is_not_reported_as_taken() {
    workers::block_on(async {
        let (producer, view, mut doc) = producer_of("Jon").await;
        let first = pushed(&producer, &view).await;
        rename(&producer, &mut doc, "Jonny").await;
        rename(&producer, &mut doc, "Jonathan").await;
        let third = pushed(&producer, &view).await;

        let (peer, _) = view_only_peer().await;
        assert_eq!(take(&peer, &view, &first).await, TakenVersion::Held);
        replace_users(
            &peer,
            r#"type Users @policy(id: "policy", resource: "users") { name: String }"#,
        )
        .await;
        for version in [&first, &third] {
            assert_eq!(take(&peer, &view, version).await, TakenVersion::NotTaken);
        }
        assert!(peer.view_staged_markers().await.unwrap().is_empty());
    })
    .unwrap();
}

/// Replaces `db`'s empty `Users` with the one `sdl` defines.
async fn replace_users(db: &Arc<DB>, sdl: &str) {
    db.delete_collection("Users").await.unwrap();
    db.add_collection(&defra_core::RequestContext::ambient(), sdl)
        .await
        .unwrap();
}

/// A staged version that became whole after the source gained a policy stays
/// staged, since its push is not sent again, and is admitted once the policy
/// is gone.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_staged_version_refused_by_a_policy_is_kept_until_it_is_taken() {
    workers::block_on(async {
        let (producer, view) = producer("Jon").await;
        let version = pushed(&producer, &view).await;
        let (peer, _) = view_only_peer().await;
        let marker = StagedMarker {
            collection: view.collection_id.clone(),
            peer: "pusher".into(),
            direct: true,
            header: version.header_bytes.clone(),
        };
        peer.stage_view_version(
            view.root_id,
            version.header_cid,
            version.header.clone(),
            marker,
            Vec::new(),
        )
        .await
        .unwrap();

        replace_users(
            &peer,
            r#"type Users @policy(id: "policy", resource: "users") { name: String }"#,
        )
        .await;
        assert_eq!(admit(&peer, &view, &version).await, Admitted::NoGeneration);
        assert_eq!(peer.view_staged_markers().await.unwrap().len(), 1);
        assert!(served(&peer, &view).await.is_empty());

        replace_users(&peer, "type Users { name: String }").await;
        assert_eq!(admit(&peer, &view, &version).await, Admitted::New);
        assert!(peer.view_staged_markers().await.unwrap().is_empty());
        assert_eq!(served(&peer, &view).await, ["Jon"]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_dropped_staged_version_leaves_nothing_and_records_no_more_items() {
    workers::block_on(async {
        let (producer, view) = producer("Jon").await;
        let version = pushed(&producer, &view).await;
        let (peer, _) = view_only_peer().await;
        let marker = StagedMarker {
            collection: view.collection_id.clone(),
            peer: "pusher".into(),
            direct: true,
            header: version.header_bytes.clone(),
        };
        peer.stage_view_version(
            view.root_id,
            version.header_cid,
            version.header.clone(),
            marker,
            Vec::new(),
        )
        .await
        .unwrap();
        let staged = peer
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(peer.view_staged_held(&staged).await.unwrap(), Some(false));
        assert!(peer.drop_view_staged(staged, false).await.unwrap());
        assert!(peer.view_staged_markers().await.unwrap().is_empty());
        let items = (0..)
            .zip(version.items.clone())
            .map(|(index, (cid, bytes))| StagedItem { index, cid, bytes })
            .collect();
        assert!(!peer
            .record_view_staged_items(view.root_id, version.header_cid, items)
            .await
            .unwrap());
        assert_eq!(
            peer.view_staged(view.root_id, version.header_cid)
                .await
                .unwrap(),
            None
        );
        assert!(served(&peer, &view).await.is_empty());
    })
    .unwrap();
}
