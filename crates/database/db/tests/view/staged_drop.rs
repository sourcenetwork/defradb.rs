//! Dropping a staged version a page per transaction
//! (`defra.view.sync.admission.staged_reclaim`, `proofs/tla/ViewStagedDrop.tla`):
//! its item keys and their blocks go, the last ones first, whatever number of
//! outputs its header names; a push of the version stops the drop, and no
//! page deletes a block that is served.

use std::sync::Arc;

use cid::Cid;
use db::{TakenVersion, DB};
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::GroupHeader;
use defra_core::RequestContext;
use schema::CollectionVersion;
use storage::corekv::Key;
use storage::keys::view::ViewStagingKey;
use views::sync::{Admitted, ReceivedVersion, Staged, StagedItem, StagedMarker};

use super::pull::served;
use super::pushed_admission::{producer, pushed, view_only_peer};

/// A version of the view with `held` made-up items here, of the `count` its
/// header names: these tests never read an item's document.
struct Version {
    view: u32,
    cid: Cid,
    header: GroupHeader,
    marker: StagedMarker,
    items: Vec<StagedItem>,
}

impl Version {
    async fn new(view: &CollectionVersion, count: u64, held: u32) -> Self {
        let (from, source) = producer("Jon").await;
        let mut header = pushed(&from, &source).await.header;
        header.count = count;
        let bytes = header.encode().unwrap();
        Self {
            view: view.root_id,
            cid: generate_cid_from_bytes(&bytes).unwrap(),
            marker: marker(view, bytes),
            header,
            items: (0..held)
                .map(|index| {
                    let bytes = index.to_be_bytes().to_vec();
                    let cid = generate_cid_from_bytes(&bytes).unwrap();
                    StagedItem { index, cid, bytes }
                })
                .collect(),
        }
    }

    /// Stages it on `peer` with `items`.
    async fn stage(&self, peer: &Arc<DB>, items: Vec<StagedItem>) {
        let taken = peer
            .stage_view_version(
                self.view,
                self.cid,
                self.header.clone(),
                self.marker.clone(),
                items,
            )
            .await
            .unwrap();
        assert_eq!(taken, TakenVersion::Staged);
    }

    async fn staged(&self, peer: &DB) -> Option<Staged> {
        peer.view_staged(self.view, self.cid).await.unwrap()
    }

    async fn finish(&self, peer: &DB) {
        peer.finish_view_drop(self.view, self.cid, &self.marker.collection)
            .await
            .unwrap();
    }

    /// Marks it as being dropped, then runs `pages` pages of `size` items;
    /// returns whether the last one said nothing is left.
    async fn drop_pages(&self, peer: &DB, pages: usize, size: usize) -> bool {
        let staged = self.staged(peer).await.unwrap();
        let txn = peer.new_txn(false).await.unwrap();
        assert!(
            views::sync::begin_drop(&txn.datastore().unwrap(), &staged, false)
                .await
                .unwrap()
        );
        txn.commit().await.unwrap();
        let mut done = false;
        for _ in 0..pages {
            let txn = peer.new_txn(false).await.unwrap();
            done = page(&txn, self.view, self.cid, size).await;
            txn.commit().await.unwrap();
        }
        done
    }

    /// The indexes of the items that have a key on `peer`, and of those whose
    /// block is stored there.
    async fn stored(&self, peer: &DB) -> (Vec<u32>, Vec<u32>) {
        let txn = peer.new_txn(true).await.unwrap();
        let (mut keys, mut blocks) = (Vec::new(), Vec::new());
        for item in &self.items {
            let key = ViewStagingKey::item(self.view, self.cid, item.index).bytes();
            if txn.datastore().unwrap().has(&key).await.unwrap() {
                keys.push(item.index);
            }
            let block = item.cid.to_bytes();
            if txn.blockstore().unwrap().has(&block).await.unwrap() {
                blocks.push(item.index);
            }
        }
        txn.discard().unwrap();
        (keys, blocks)
    }
}

fn marker(view: &CollectionVersion, header: Vec<u8>) -> StagedMarker {
    StagedMarker {
        collection: view.collection_id.clone(),
        peer: "pusher".into(),
        direct: true,
        header,
    }
}

async fn page(txn: &db::DbTxn, view: u32, header: Cid, size: usize) -> bool {
    views::sync::drop_page(
        &txn.headstore().unwrap(),
        &txn.datastore().unwrap(),
        view,
        header,
        false,
        size,
    )
    .await
    .unwrap()
}

fn items_of(version: &ReceivedVersion) -> Vec<StagedItem> {
    (0..)
        .zip(version.items.clone())
        .map(|(index, (cid, bytes))| StagedItem { index, cid, bytes })
        .collect()
}

/// How many versions the view listing says wait on `peer`.
async fn listed_staged(peer: &DB) -> u64 {
    let views = peer
        .list_views_as(&RequestContext::ambient(), None)
        .await
        .unwrap();
    views.iter().map(|view| view.status.staged).sum()
}

/// A header may name every output there is an index for: dropping its version
/// costs what was fetched of it, not what it names.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_version_naming_every_output_is_dropped() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, GroupHeader::MAX_OUTPUTS, 3).await;
        version.stage(&peer, version.items.clone()).await;
        assert_eq!(
            version.stored(&peer).await,
            (vec![0, 1, 2], vec![0, 1, 2]),
            "fetched items are in the blockstore, and named under the marker"
        );
        let staged = version.staged(&peer).await.unwrap();
        assert!(peer.drop_view_staged(staged, false).await.unwrap());
        assert_eq!(version.stored(&peer).await, (vec![], vec![]));
        assert!(peer.view_staged_markers().await.unwrap().is_empty());
    })
    .unwrap();
}

/// A version admitted or given up keeps its marker until its last item key
/// is gone, and the listing counts it no more.
#[test]
#[mantra_macros::req_test("defra.view.status.listing.fields")]
fn a_version_being_dropped_is_not_listed_as_staged() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, 10, 7).await;
        version.stage(&peer, version.items.clone()).await;
        assert_eq!(listed_staged(&peer).await, 1);
        assert!(!version.drop_pages(&peer, 1, 2).await);
        assert_eq!(listed_staged(&peer).await, 0);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_drop_goes_page_by_page_and_a_push_stops_it() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, 10, 7).await;
        version.stage(&peer, version.items.clone()).await;

        assert!(!version.drop_pages(&peer, 2, 2).await);
        assert_eq!(version.stored(&peer).await, (vec![0, 1, 2], vec![0, 1, 2]));
        assert!(version.staged(&peer).await.unwrap().is_dropping());
        assert_eq!(
            peer.view_staged_markers().await.unwrap().len(),
            1,
            "a restart finds the drop to finish"
        );
        let more = vec![version.items[3].clone()];
        assert!(
            !peer
                .record_view_staged_items(version.view, version.cid, more)
                .await
                .unwrap(),
            "nothing is recorded under a version being dropped"
        );

        version.stage(&peer, Vec::new()).await;
        version.finish(&peer).await;
        let staged = version.staged(&peer).await.unwrap();
        assert!(!staged.is_dropping());
        assert_eq!(staged.next_index(), 3, "the fetch goes on where it can");
        assert_eq!(version.stored(&peer).await, (vec![0, 1, 2], vec![0, 1, 2]));

        assert!(!version.drop_pages(&peer, 1, 2).await);
        version.finish(&peer).await;
        assert_eq!(version.stored(&peer).await, (vec![], vec![]));
        assert_eq!(version.staged(&peer).await, None);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_drop_decided_before_a_push_leaves_it() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, 10, 2).await;
        version.stage(&peer, version.items.clone()).await;
        let before = version.staged(&peer).await.unwrap();
        version.stage(&peer, Vec::new()).await;
        assert!(!peer.drop_view_staged(before, false).await.unwrap());
        let staged = version.staged(&peer).await.unwrap();
        assert!(!staged.is_dropping());
        assert_eq!(staged.next_index(), 2);
    })
    .unwrap();
}

/// The producer's own version staged beside its output, as a node that
/// changed role can hold it: the drop looks at the output, not at the marker.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_page_keeps_the_blocks_of_a_served_version() {
    workers::block_on(async {
        let (db, view) = producer("Jon").await;
        let version = pushed(&db, &view).await;
        let txn = db.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        let marker = marker(&view, version.header_bytes.clone());
        views::sync::stage_version(&datastore, view.root_id, version.header_cid, &marker, 1)
            .await
            .unwrap();
        views::sync::record_staged_items(
            &datastore,
            view.root_id,
            version.header_cid,
            &items_of(&version),
        )
        .await
        .unwrap();
        drop(datastore);
        txn.commit().await.unwrap();

        let staged = db
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .unwrap();
        assert!(db.drop_view_staged(staged, false).await.unwrap());
        assert!(db.view_staged_markers().await.unwrap().is_empty());
        assert_eq!(served(&db, &view).await, ["Jon"]);
    })
    .unwrap();
}

/// A block put since the page began, as the node's own build or a pull puts
/// it with the output that serves it, makes the page fail.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_page_conflicts_with_a_block_put_since() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, 10, 3).await;
        version.stage(&peer, version.items.clone()).await;
        version.drop_pages(&peer, 0, 0).await;

        let open = peer.new_txn(false).await.unwrap();
        assert!(page(&open, version.view, version.cid, 8).await);
        let build = peer.new_txn(false).await.unwrap();
        let block = &version.items[1];
        build
            .blockstore()
            .unwrap()
            .set(&block.cid.to_bytes(), &block.bytes)
            .await
            .unwrap();
        build.commit().await.unwrap();
        assert!(open.commit().await.is_err());
        assert_eq!(version.stored(&peer).await, (vec![0, 1, 2], vec![0, 1, 2]));
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
fn a_version_dropped_since_it_was_seen_whole_is_not_admitted() {
    workers::block_on(async {
        let (from, source) = producer("Jon").await;
        let version = pushed(&from, &source).await;
        let (peer, view) = view_only_peer().await;
        let stage = || {
            peer.stage_view_version(
                view.root_id,
                version.header_cid,
                version.header.clone(),
                marker(&view, version.header_bytes.clone()),
                items_of(&version),
            )
        };
        stage().await.unwrap();
        let whole = peer
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .unwrap();
        assert!(whole.is_whole());
        assert!(peer.drop_view_staged(whole.clone(), false).await.unwrap());
        assert_eq!(
            peer.admit_view_staged(whole, Vec::new()).await.unwrap(),
            None
        );
        assert!(served(&peer, &view).await.is_empty());

        stage().await.unwrap();
        let whole = peer
            .view_staged(view.root_id, version.header_cid)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            peer.admit_view_staged(whole, Vec::new()).await.unwrap(),
            Some(Admitted::New)
        );
        assert_eq!(served(&peer, &view).await, ["Jon"]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_large_admitted_version_leaves_no_item_keys() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let version = Version::new(&view, 600, 600).await;
        version.stage(&peer, version.items.clone()).await;
        let whole = version.staged(&peer).await.unwrap();
        assert_eq!(
            peer.admit_view_staged(whole, Vec::new()).await.unwrap(),
            Some(Admitted::New)
        );
        assert!(version.staged(&peer).await.unwrap().is_dropping());
        version.finish(&peer).await;
        let (keys, blocks) = version.stored(&peer).await;
        assert!(keys.is_empty());
        assert_eq!(blocks.len(), 600, "the output's blocks stay");
        assert_eq!(version.staged(&peer).await, None);
    })
    .unwrap();
}

/// A view deleted and created again has a new short ID and the same blocks.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_view_created_again_keeps_the_blocks() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let mut version = Version::new(&view, 10, 3).await;
        version.view = view.root_id + 1000;
        let txn = peer.new_txn(false).await.unwrap();
        let datastore = txn.datastore().unwrap();
        views::sync::stage_version(&datastore, version.view, version.cid, &version.marker, 1)
            .await
            .unwrap();
        views::sync::record_staged_items(&datastore, version.view, version.cid, &version.items)
            .await
            .unwrap();
        drop(datastore);
        txn.commit().await.unwrap();

        let staged = version.staged(&peer).await.unwrap();
        assert!(peer.drop_view_staged(staged, false).await.unwrap());
        assert_eq!(version.stored(&peer).await, (vec![], vec![0, 1, 2]));
    })
    .unwrap();
}

/// A direct push was answered as taken, so a broadcast of the same version
/// leaves it owed to its pusher; a direct push takes a broadcast version over.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.staged_reclaim")]
fn a_broadcast_does_not_undo_a_direct_push() {
    workers::block_on(async {
        let (peer, view) = view_only_peer().await;
        let mut version = Version::new(&view, 10, 1).await;
        let pushed = version.marker.clone();
        let broadcast = StagedMarker {
            peer: "broadcaster".into(),
            direct: false,
            ..pushed.clone()
        };
        version.marker = broadcast.clone();
        version.stage(&peer, Vec::new()).await;
        assert_eq!(version.staged(&peer).await.unwrap().marker, broadcast);
        for marker in [pushed.clone(), broadcast] {
            version.marker = marker;
            version.stage(&peer, Vec::new()).await;
            assert_eq!(version.staged(&peer).await.unwrap().marker, pushed);
        }
    })
    .unwrap();
}
