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
use serde_json::Value;
use storage::RegolithStore;
use views::eligibility::SyncRefusal;
use views::sync::{Admitted, Assembly, ReceivedVersion, Refusal};

const USERS: &str = "type Users { name: String }";

/// A node holding `names` as users and a Single view over their names.
async fn node(names: &[&str]) -> (Arc<DB>, CollectionVersion) {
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

async fn add_user(db: &Arc<DB>, name: &str) {
    let schema = query::parse_sdl(USERS).unwrap().remove(0);
    let mut doc = Document::new(schema);
    doc.set("name", name).unwrap();
    AutoCommitMutator::new(Arc::clone(db))
        .create("Users", doc)
        .await
        .unwrap();
}

/// Every name the view serves, sorted.
async fn served(db: &DB, view: &CollectionVersion) -> Vec<String> {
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
        names.extend(page.items.iter().map(|item| {
            let row: Value = serde_json::from_slice(&item.bytes).unwrap();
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

/// Pulls `into`'s view from `from`, as a pull over the network does, with
/// `tamper` changing the blocks `from` sends first.
async fn pull<T>(from: &DB, into: &Arc<DB>, view: &CollectionVersion, tamper: T) -> Pulled
where
    T: Tamper,
{
    let (definition, mut assembly) = fetch(from, into, view, tamper).await;
    let versions = assembly.complete();
    Pulled {
        admitted: admit(into, view, definition, versions).await,
        refused: assembly.finish(),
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

/// The definition `from` answers a pull with, and the blocks it sends for the
/// entries `into` lacks.
async fn fetch<T>(from: &DB, into: &Arc<DB>, view: &CollectionVersion, tamper: T) -> (Cid, Assembly)
where
    T: Tamper,
{
    let (_, answer) = from
        .view_pull_answer(&view.collection_id)
        .await
        .unwrap()
        .expect("the responder serves the view");
    let definition = answer.definition;
    let remote = from
        .view_pull_local(view.root_id, definition.to_string())
        .await
        .unwrap()
        .unwrap();
    let local = into
        .view_pull_local(view.root_id, definition.to_string())
        .await
        .unwrap()
        .expect("the puller serves the answer's definition");
    let differences = prolly::diff(&local.nodes, &local.tree, &remote.nodes, &remote.tree)
        .await
        .unwrap();
    let shape = into.view_to_pull("UserView").await.unwrap().unwrap().shape;
    let mut assembly = Assembly::new(definition, shape);
    let mut wanted = assembly.entries(&differences);
    while !wanted.is_empty() {
        let blocks = from.view_blocks(definition, wanted.clone()).await.unwrap();
        let blocks = wanted
            .into_iter()
            .zip(blocks)
            .filter_map(|(cid, bytes)| Some((cid, bytes?)))
            .filter(|_| tamper.sends())
            .map(|(cid, bytes)| tamper.block(cid, bytes))
            .collect();
        wanted = assembly.blocks(blocks);
    }
    (definition, assembly)
}

/// Changes a block on its way.
trait Tamper {
    fn block(&self, cid: Cid, bytes: Vec<u8>) -> (Cid, Vec<u8>);

    /// Whether the block is sent at all.
    fn sends(&self) -> bool {
        true
    }
}

/// Sends every block as it is.
struct Untouched;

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
        let (puller, _) = node(&[]).await;
        assert!(served(&puller, &view).await.is_empty());
        let pulled = pull(&producer, &puller, &view, Untouched).await;
        assert!(pulled.refused.is_empty(), "{:?}", pulled.refused);
        assert_eq!(pulled.admitted, [Admitted::New, Admitted::New]);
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
        let (puller, _) = node(&[]).await;
        let (definition, mut assembly) = fetch(&producer, &puller, &view, Untouched).await;
        let mut first = assembly.complete();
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
        let (puller, _) = node(&[]).await;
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
        let (puller, _) = node(&[]).await;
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

#[test]
#[mantra_macros::req_test("defra.view.sync.admission.header_fits_view")]
#[mantra_macros::req_test("defra.view.sync.admission.invalid")]
fn a_header_whose_group_the_view_cannot_have_is_refused() {
    workers::block_on(async {
        let (producer, view) = node(&["John"]).await;
        let (puller, _) = node(&[]).await;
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
        let (producer, view) = node(&["John"]).await;
        let (puller, _) = node(&["Fred"]).await;
        let pulled = pull(&producer, &puller, &view, Untouched).await;
        assert_eq!(pulled.admitted, [Admitted::New]);
        assert_eq!(served(&puller, &view).await, ["Fred", "John"]);

        let back = pull(&puller, &producer, &view, Untouched).await;
        assert_eq!(back.admitted, [Admitted::New], "only Fred is new to it");
        assert_eq!(served(&producer, &view).await, ["Fred", "John"]);
    })
    .unwrap();
}
