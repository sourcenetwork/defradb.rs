//! A view's output pulled from another node, without the network: the
//! puller compares its view-level tree with the responder's, assembles the
//! versions whose entries differ from the blocks the responder serves, and
//! admits them (`defra.view.sync.pull`, `defra.view.sync.admission`,
//! `proofs/tla/ViewPull.tla`).

use std::sync::Arc;

use cid::Cid;
use db::{AutoCommitMutator, DB};
use defra_core::block::generate_cid_from_bytes;
use defra_core::view_block::{GroupHeader, ViewItem};
use document::Document;
use query::fetcher::ViewCacheStream;
use query::mutator::DocMutator;
use schema::CollectionVersion;
use storage::RegolithStore;
use views::eligibility::SyncRefusal;
use views::generation::{Generation, GenerationRecord};
use views::role::ViewRole;
use views::sync::{Admitted, Assembly, ReceivedVersion, Refusal};

pub(super) const USERS: &str = "type Users { name: String }";

/// A node holding `names` as users and a Single view over their names.
pub(super) async fn node(names: &[&str]) -> (Arc<DB>, CollectionVersion) {
    let db = Arc::new(DB::new(RegolithStore::in_memory().unwrap()).unwrap());
    db.add_collection(&defra_core::RequestContext::ambient(), USERS)
        .await
        .unwrap();
    for name in names {
        add_user(&db, name).await;
    }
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
    (db, view)
}

pub(super) async fn add_user(db: &Arc<DB>, name: &str) {
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mut doc = Document::new(schema);
    doc.set("name", name).unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Users", doc)
        .await
        .unwrap();
}

/// The generation a view-only peer's switch fills.
const SWITCH: u64 = 1 << 40;

/// A view-only peer of the view: what a node that only received the view's
/// definition holds, a switch to it building and nothing served
/// (`defra.view.sync.view_only.switch`), so it takes other nodes' versions
/// (`defra.view.sync.admission.maintained_refusal`). A node that adds a view
/// maintains it, so the record is written as the switch's start writes it.
pub(super) async fn view_only_peer() -> (Arc<DB>, CollectionVersion) {
    let (db, view) = node(&[]).await;
    let switch = Generation {
        id: SWITCH,
        version_id: view.version_id.clone(),
        role: ViewRole::ViewOnly,
        sources: Vec::new(),
    };
    write_record(
        &db,
        &view,
        GenerationRecord {
            building: Some(switch),
            ..Default::default()
        },
    )
    .await;
    let txn = db.new_txn(false).await.unwrap();
    views::tree::start(
        &txn.headstore().unwrap(),
        view.root_id,
        SWITCH,
        view.view_storage,
    )
    .await
    .unwrap();
    txn.commit().await.unwrap();
    assert!(
        !db.view_to_pull("UserView")
            .await
            .unwrap()
            .unwrap()
            .maintained_here
    );
    (db, view)
}

/// Completes the view-only peer's switch, as #4708's switch does once it
/// has pulled everything: the switch's generation is served.
async fn complete_switch(db: &DB, view: &CollectionVersion) {
    let switch = Generation {
        id: SWITCH,
        version_id: view.version_id.clone(),
        role: ViewRole::ViewOnly,
        sources: Vec::new(),
    };
    write_record(
        db,
        view,
        GenerationRecord {
            serving: Some(switch),
            ..Default::default()
        },
    )
    .await;
}

async fn write_record(db: &DB, view: &CollectionVersion, record: GenerationRecord) {
    let txn = db.new_txn(false).await.unwrap();
    views::generation::write_record(&txn.headstore().unwrap(), view.root_id, &record)
        .await
        .unwrap();
    txn.commit().await.unwrap();
}

/// The view-level tree of the generation `db` serves, as its answer to a
/// pull walks it.
async fn served_tree(db: &DB, view: &CollectionVersion) -> (prolly::MemStore, prolly::Tree) {
    let txn = db.new_txn(true).await.unwrap();
    let generation = views::generation::serving_generation(&txn.headstore().unwrap(), view.root_id)
        .await
        .unwrap()
        .expect("the responder serves a generation");
    let tree = views::tree::build_in_memory(&txn.datastore().unwrap(), view.root_id, generation)
        .await
        .unwrap();
    let _ = txn.discard();
    tree
}

/// Every name the view serves, sorted.
pub(super) async fn served(db: &DB, view: &CollectionVersion) -> Vec<String> {
    let txn = db.new_txn(true).await.unwrap();
    let mut stream = views::CacheStream::open(
        &txn.headstore().unwrap(),
        &txn.datastore().unwrap(),
        view.root_id,
    )
    .await
    .unwrap();
    let mut names = Vec::new();
    loop {
        let page = stream
            .next_page(
                query::fetcher::VIEW_CACHE_PAGE_MAX_ITEMS,
                query::fetcher::VIEW_CACHE_PAGE_MAX_BYTES,
            )
            .await
            .unwrap();
        names.extend(page.items.into_iter().map(|item| {
            let row = item.row.into_json().unwrap();
            row["name"].as_str().unwrap().to_owned()
        }));
        if page.exhausted {
            break;
        }
    }
    stream.close().await.unwrap();
    names.sort();
    names
}

/// What a pull did: each admitted version's outcome, and what was refused.
struct Pulled {
    admitted: Vec<Admitted>,
    refused: Vec<(Cid, Refusal)>,
}

/// What a pull fetched: the answer's definition, the versions it assembled
/// whole, and what was refused.
pub(super) struct Fetched {
    pub(super) definition: Cid,
    pub(super) versions: Vec<ReceivedVersion>,
    pub(super) refused: Vec<(Cid, Refusal)>,
}

/// Pulls `into`'s view from `from`, as a pull over the network does, with
/// `tamper` changing the blocks `from` sends first.
async fn pull<T>(from: &DB, into: &Arc<DB>, view: &CollectionVersion, tamper: T) -> Pulled
where
    T: Tamper,
{
    let fetched = fetch(from, into, view, tamper).await;
    Pulled {
        admitted: admit(into, view, fetched.definition, fetched.versions).await,
        refused: fetched.refused,
    }
}

/// Admits `versions` as one page of a pull into `into`'s view.
async fn admit(
    into: &Arc<DB>,
    view: &CollectionVersion,
    definition: Cid,
    versions: Vec<ReceivedVersion>,
) -> Vec<Admitted> {
    into.admit_view_versions(
        view.root_id,
        definition.to_string(),
        Arc::new(versions),
        Arc::new(Vec::new()),
    )
    .await
    .unwrap()
}

/// Fetches the versions `into` lacks of `from`'s view, as a pull over the
/// network does, with `tamper` changing the blocks `from` sends first.
pub(super) async fn fetch<T>(
    from: &DB,
    into: &Arc<DB>,
    view: &CollectionVersion,
    tamper: T,
) -> Fetched
where
    T: Tamper,
{
    let (_, answer) = from
        .view_pull_answer(&view.collection_id)
        .await
        .unwrap()
        .expect("the responder serves the view");
    let definition = answer.definition;
    let (remote_nodes, remote_tree) = served_tree(from, view).await;
    let local = into
        .view_pull_local(view.root_id, definition.to_string(), None)
        .await
        .unwrap()
        .expect("the puller serves the answer's definition");
    let differences = prolly::diff(&local.nodes, &local.tree, &remote_nodes, &remote_tree)
        .await
        .unwrap();
    let shape = into.view_to_pull("UserView").await.unwrap().unwrap().shape;
    let mut assembly = Assembly::new(definition, shape);
    let mut wanted = assembly.entries(&differences);
    while !wanted.is_empty() {
        let blocks = from
            .view_blocks(definition, wanted.clone(), usize::MAX)
            .await
            .unwrap();
        let blocks = wanted
            .into_iter()
            .zip(blocks)
            .filter_map(|(cid, bytes)| Some((cid, bytes?)))
            .filter(|_| tamper.sends())
            .map(|(cid, bytes)| tamper.block(cid, bytes))
            .collect();
        wanted = assembly.blocks(blocks);
    }
    let versions = assembly.complete();
    Fetched {
        definition,
        versions,
        refused: assembly.finish(),
    }
}

/// Changes a block on its way.
pub(super) trait Tamper {
    fn block(&self, cid: Cid, bytes: Vec<u8>) -> (Cid, Vec<u8>);

    /// Whether the block is sent at all.
    fn sends(&self) -> bool {
        true
    }
}

/// Sends every block as it is.
pub(super) struct Untouched;

impl Tamper for Untouched {
    fn block(&self, cid: Cid, bytes: Vec<u8>) -> (Cid, Vec<u8>) {
        (cid, bytes)
    }
}

/// Lists its entries and sends none of their blocks.
struct Withheld;

impl Tamper for Withheld {
    fn block(&self, cid: Cid, bytes: Vec<u8>) -> (Cid, Vec<u8>) {
        (cid, bytes)
    }

    fn sends(&self) -> bool {
        false
    }
}

/// Sends each item's bytes with a trailing byte, under its own CID.
struct WrongBytes;

impl Tamper for WrongBytes {
    fn block(&self, cid: Cid, mut bytes: Vec<u8>) -> (Cid, Vec<u8>) {
        if ViewItem::decode(&bytes).is_ok() {
            bytes.push(0);
        }
        (cid, bytes)
    }
}

/// Re-encodes each header with a kind the view cannot have, under the CID of
/// its new bytes, and points its items at it.
struct WrongKind;

impl Tamper for WrongKind {
    fn block(&self, cid: Cid, bytes: Vec<u8>) -> (Cid, Vec<u8>) {
        let Ok(mut header) = GroupHeader::decode(&bytes) else {
            return (cid, bytes);
        };
        header.kind = 7;
        let (bytes, cid) = header.encode_with_cid().unwrap();
        (cid, bytes)
    }
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.sync_documents")]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
#[mantra_macros::req_test("defra.view.sync.admission.every_generation")]
fn a_pull_brings_every_version_whole_and_the_trees_then_agree() {
    workers::block_on(async {
        let (producer, view) = node(&["Fred", "John"]).await;
        let (puller, _) = view_only_peer().await;
        assert!(served(&puller, &view).await.is_empty());
        let pulled = pull(&producer, &puller, &view, Untouched).await;
        assert!(pulled.refused.is_empty(), "{:?}", pulled.refused);
        assert_eq!(pulled.admitted, [Admitted::New, Admitted::New]);
        complete_switch(&puller, &view).await;
        assert_eq!(served(&puller, &view).await, ["Fred", "John"]);

        let again = pull(&producer, &puller, &view, Untouched).await;
        assert!(again.admitted.is_empty(), "equal trees fetch nothing");
    })
    .unwrap();
}

/// The source gains a policy between two pages of a pull: the first page
/// stays, and nothing of the second is admitted.
#[test]
#[mantra_macros::req_test("defra.view.sync.eligibility.becomes_ineligible")]
#[mantra_macros::req_test("defra.view.sync.eligibility.ineligible")]
fn a_policy_added_while_a_pull_runs_stops_it_at_that_commit() {
    workers::block_on(async {
        let (producer, view) = node(&["Fred", "John"]).await;
        let (puller, _) = view_only_peer().await;
        let fetched = fetch(&producer, &puller, &view, Untouched).await;
        let (definition, mut first) = (fetched.definition, fetched.versions);
        let second = first.split_off(1);
        assert_eq!(second.len(), 1);
        assert_eq!(
            admit(&puller, &view, definition, first).await,
            [Admitted::New]
        );

        puller.delete_collection("Users").await.unwrap();
        puller
            .add_collection(
                &defra_core::RequestContext::ambient(),
                r#"type Users @policy(id: "policy", resource: "users") { name: String }"#,
            )
            .await
            .unwrap();
        assert!(matches!(
            puller.view_sync_refusal("UserView").await.unwrap(),
            Some(SyncRefusal::Policy { .. })
        ));
        assert_eq!(
            admit(&puller, &view, definition, second).await,
            [Admitted::NoGeneration]
        );
        complete_switch(&puller, &view).await;
        assert_eq!(served(&puller, &view).await.len(), 1);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.invalid")]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
fn an_item_that_does_not_match_its_cid_refuses_its_version() {
    workers::block_on(async {
        let (producer, view) = node(&["John"]).await;
        let (puller, _) = view_only_peer().await;
        let pulled = pull(&producer, &puller, &view, WrongBytes).await;
        assert!(pulled.admitted.is_empty());
        assert!(pulled
            .refused
            .iter()
            .any(|(_, refusal)| matches!(refusal, Refusal::CidMismatch { .. })));
        assert!(served(&puller, &view).await.is_empty());
    })
    .unwrap();
}

/// A pull is complete only when nothing was refused, so a peer that lists
/// entries and sends none of their blocks does not complete one.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
#[mantra_macros::req_test("defra.view.sync.pull")]
fn entries_whose_blocks_are_never_sent_leave_the_pull_incomplete() {
    workers::block_on(async {
        let (producer, view) = node(&["Fred", "John"]).await;
        let (puller, _) = view_only_peer().await;
        let pulled = pull(&producer, &puller, &view, Withheld).await;
        assert!(pulled.admitted.is_empty());
        assert!(
            matches!(
                pulled.refused.as_slice(),
                [(_, Refusal::NotSent { count: 2, .. })]
            ),
            "{:?}",
            pulled.refused
        );
    })
    .unwrap();
}

/// The tree names all of a group's entries together, so a version still
/// incomplete once the walk has moved on to a later group is let go, not held
/// until the pull ends, and the versions after it are still taken.
#[test]
#[mantra_macros::req_test("defra.view.sync.admission.complete")]
fn an_incomplete_version_is_let_go_once_the_walk_passes_its_group() {
    workers::block_on(async {
        let (producer, view) = node(&["Fred", "John"]).await;
        let (puller, _) = view_only_peer().await;
        let (_, answer) = producer
            .view_pull_answer(&view.collection_id)
            .await
            .unwrap()
            .unwrap();
        let definition = answer.definition;
        let (remote_nodes, remote_tree) = served_tree(&producer, &view).await;
        let local = puller
            .view_pull_local(view.root_id, definition.to_string(), None)
            .await
            .unwrap()
            .unwrap();
        let differences = prolly::diff(&local.nodes, &local.tree, &remote_nodes, &remote_tree)
            .await
            .unwrap();
        assert_eq!(differences.len(), 2);
        let sent = |cid: Cid| {
            let producer = &producer;
            async move {
                let found = producer.view_blocks(definition, vec![cid], usize::MAX);
                vec![(cid, found.await.unwrap().remove(0).unwrap())]
            }
        };
        let shape = puller
            .view_to_pull("UserView")
            .await
            .unwrap()
            .unwrap()
            .shape;
        let mut assembly = Assembly::new(definition, shape);

        // The first group's item comes, and its header never does.
        let item = assembly.entries(&differences[..1]).remove(0);
        let withheld = assembly.blocks(sent(item).await);
        assembly.pass();
        assert_eq!((withheld.len(), assembly.held()), (1, 1));

        let item = assembly.entries(&differences[1..]).remove(0);
        let header = assembly.blocks(sent(item).await).remove(0);
        assembly.pass();
        assert_eq!(assembly.held(), 1, "only the walk's own group is held");
        assembly.blocks(sent(header).await);
        assert_eq!(assembly.complete().len(), 1);
        let refused = assembly.finish();
        assert!(
            matches!(
                refused.as_slice(),
                [(header, Refusal::Incomplete { sent: 1, .. })] if *header == withheld[0]
            ),
            "{refused:?}"
        );
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.header_fits_view")]
#[mantra_macros::req_test("defra.view.sync.admission.invalid")]
fn a_header_whose_group_the_view_cannot_have_is_refused() {
    workers::block_on(async {
        let (producer, view) = node(&["John"]).await;
        let (puller, _) = view_only_peer().await;
        let pulled = pull(&producer, &puller, &view, WrongKind).await;
        assert!(pulled.admitted.is_empty());
        assert!(
            pulled
                .refused
                .iter()
                .any(|(_, refusal)| matches!(refusal, Refusal::Header { .. })),
            "{:?}",
            pulled.refused
        );
        assert!(served(&puller, &view).await.is_empty());
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.parents_once")]
fn a_header_naming_its_parent_twice_is_refused() {
    use ipld_core::ipld::Ipld;
    use std::collections::BTreeMap;

    let parent = generate_cid_from_bytes(b"parent").unwrap();
    let header = BTreeMap::from([
        ("key".to_owned(), Ipld::Bytes(vec![0; 16])),
        ("kind".to_owned(), Ipld::Integer(0)),
        ("root".to_owned(), Ipld::Null),
        ("view".to_owned(), Ipld::Link(parent)),
        ("count".to_owned(), Ipld::Integer(0)),
        (
            "parents".to_owned(),
            Ipld::List(vec![Ipld::Link(parent), Ipld::Link(parent)]),
        ),
        ("priority".to_owned(), Ipld::Integer(2)),
    ]);
    let bytes = serde_ipld_dagcbor::to_vec(&Ipld::Map(header)).unwrap();
    let cid = generate_cid_from_bytes(&bytes).unwrap();
    let mut assembly = Assembly::new(parent, defra_core::view_block::GroupShape::Source);
    assembly.blocks(vec![(cid, bytes)]);
    let refused = assembly.finish();
    assert!(
        matches!(refused.as_slice(), [(_, Refusal::Header { reason, .. })] if reason.contains("more than once")),
        "{refused:?}"
    );
}

#[test]
#[mantra_macros::req_test("defra.view.sync.pull.absence")]
fn a_pull_never_drops_a_group_the_peer_lacks() {
    workers::block_on(async {
        let (john, view) = node(&["John"]).await;
        let (fred, _) = node(&["Fred"]).await;
        let (puller, _) = view_only_peer().await;
        let pulled = pull(&fred, &puller, &view, Untouched).await;
        assert_eq!(pulled.admitted, [Admitted::New]);
        let pulled = pull(&john, &puller, &view, Untouched).await;
        assert_eq!(pulled.admitted, [Admitted::New], "only John is new to it");
        complete_switch(&puller, &view).await;
        assert_eq!(served(&puller, &view).await, ["Fred", "John"]);
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.maintained_refusal")]
fn a_maintaining_node_takes_no_other_nodes_versions() {
    workers::block_on(async {
        let (john, view) = node(&["John"]).await;
        let (fred, _) = node(&["Fred"]).await;
        assert!(
            fred.view_to_pull("UserView")
                .await
                .unwrap()
                .unwrap()
                .maintained_here
        );
        let definition = john
            .view_pull_answer(&view.collection_id)
            .await
            .unwrap()
            .unwrap()
            .1
            .definition;
        assert!(
            fred.view_pull_local(view.root_id, definition.to_string(), None)
                .await
                .unwrap()
                .is_none(),
            "a maintaining node compares with no tree, so it fetches nothing"
        );

        let (puller, _) = view_only_peer().await;
        let fetched = fetch(&john, &puller, &view, Untouched).await;
        assert_eq!(fetched.versions.len(), 1);
        let admitted = fred
            .admit_view_versions(
                view.root_id,
                fetched.definition.to_string(),
                Arc::new(fetched.versions),
                Arc::new(Vec::new()),
            )
            .await
            .unwrap();
        assert_eq!(admitted, [Admitted::NoGeneration]);
        assert_eq!(served(&fred, &view).await, ["Fred"]);
    })
    .unwrap();
}

/// A pull that finds the peer's tree the same as its own reads no output of
/// its own; against any other root it has the whole tree to compare.
#[test]
fn an_equal_root_is_compared_without_building_the_tree() {
    workers::block_on(async {
        let (db, view) = node(&["John", "Fred"]).await;
        let (_, kept) = served_tree(&db, &view).await;
        assert!(kept.root().is_some());
        let txn = db.new_txn(true).await.unwrap();
        let (headstore, datastore) = (txn.headstore().unwrap(), txn.datastore().unwrap());
        let generation = views::generation::serving_generation(&headstore, view.root_id)
            .await
            .unwrap()
            .unwrap();
        let compared = |remote| {
            views::tree::compared_tree(&headstore, &datastore, view.root_id, generation, remote)
        };
        let (nodes, tree) = compared(kept.root()).await.unwrap();
        assert_eq!((nodes.len(), tree.root()), (0, kept.root()));
        let (nodes, tree) = compared(None).await.unwrap();
        assert!(!nodes.is_empty());
        assert_eq!(tree.root(), kept.root());
    })
    .unwrap();
}
