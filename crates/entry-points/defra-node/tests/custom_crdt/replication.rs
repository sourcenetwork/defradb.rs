//! Replication of a custom field: two nodes with the type converge under
//! concurrent writes. A node without it merges the rest of each document and
//! parks the field's blocks, and once built again with the type it merges
//! them, with no peer sending them again.
#![cfg(feature = "p2p")]

use std::net::{IpAddr, Ipv4Addr};
use std::path::Path;
use std::time::{Duration, Instant};

use defra_node::{Node, PeerKeySource, PincConfig, SyncTuning};
use serde_json::Value;

use super::max_register::MaxRegister;
use super::SDL;

const NOTE_SDL: &str = "type Note { text: String }";
const COLLECTIONS: [&str; 2] = ["Score", "Note"];

fn p2p_config() -> PincConfig {
    PincConfig {
        bind: std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        allowlist: defra_pinc::PincAllowlistConfig::AcceptAll,
        secret_key_path: None,
        load_persisted_collections: false,
        peer_key: PeerKeySource::File,
        sync: SyncTuning::default(),
        rebroadcast_on_merge: false,
        ..Default::default()
    }
}

async fn node(with_type: bool, path: Option<&Path>) -> Node {
    node_on(&[], with_type, path).await
}

/// An open loopback hub, running until its task is dropped: what reaches a
/// node over its collection's topic goes through it.
#[cfg(feature = "pinc-hub")]
async fn hub() -> (String, edge::Task<()>) {
    let seeds = defra_pinc::PeerSeeds::generate().unwrap();
    let bind = std::net::SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
    let mut config = defra_node::PincHubConfig::new(seeds, bind);
    config.members = defra_pinc::PincAllowlistConfig::AcceptAll;
    let (ticket, _, task) = defra_node::spawn_pinc_hub(config, edge::testing::edge())
        .await
        .unwrap();
    (ticket, task)
}

/// A node on `hubs`.
async fn node_on(hubs: &[String], with_type: bool, path: Option<&Path>) -> Node {
    let config = PincConfig {
        hubs: hubs.to_vec(),
        ..p2p_config()
    };
    let builder = Node::builder().with_pinc(config);
    let builder = match path {
        Some(path) => builder.data_path(path),
        None => builder,
    };
    let builder = if with_type {
        builder.with_crdt(MaxRegister::new())
    } else {
        builder
    };
    let node = builder.build().await.unwrap();
    node.add_collection(SDL).await.unwrap();
    node.add_collection(NOTE_SDL).await.unwrap();
    node.p2p()
        .unwrap()
        .add_collections(collections())
        .await
        .unwrap();
    node
}

fn collections() -> Vec<String> {
    COLLECTIONS.map(str::to_owned).to_vec()
}

async fn sleep() {
    edge::testing::edge()
        .sleep(Duration::from_millis(100))
        .await;
}

async fn address(node: &Node) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Some(address) = node
            .p2p()
            .unwrap()
            .listen_addresses()
            .await
            .unwrap()
            .first()
        {
            return address.clone();
        }
        assert!(Instant::now() < deadline, "no P2P listen address");
        sleep().await;
    }
}

/// Let `sender` push to the node at `receiver`, which `authorize` lets accept it.
async fn replicate<F, Fut>(sender: &Node, receiver: &str, authorize: F)
where
    F: ReplicateCallback<Fut>,
    Fut: std::future::Future<Output = ()>,
{
    let sender_address = address(sender).await;
    let p2p = sender.p2p().unwrap();
    p2p.connect_peer(receiver).await.unwrap();
    authorize(sender_address).await;
    p2p.add_replicator(
        collections(),
        Some(receiver),
        Default::default(),
        Vec::new(),
        None,
    )
    .await
    .unwrap();
}

async fn authorize(receiver: &Node, sender: String) {
    receiver
        .p2p()
        .unwrap()
        .add_replicator(
            collections(),
            Some(&sender),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
}

async fn run(node: &Node, request: &str) -> Value {
    let response = node.execute(request).await;
    assert!(!response.has_errors(), "{request}: {:?}", response.errors);
    response.data.unwrap()
}

/// Wait until `read` of the node's state holds.
async fn eventually<F, Fut>(what: &str, mut read: F)
where
    F: EventuallyCallback<Fut>,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = Instant::now() + Duration::from_secs(20);
    while !read().await {
        assert!(Instant::now() < deadline, "never: {what}");
        sleep().await;
    }
}

/// Whether `receiver` holds every document head `sender` has. Each document
/// replicates on its own, so one arriving says nothing about another.
async fn has_every_block(sender: &Node, receiver: &Node) -> bool {
    let heads = r#"{ _commits(filter: {fieldName: {_eq: "_C"}}) { cid } }"#;
    let sent = run(sender, heads).await["_commits"].clone();
    let held = run(receiver, heads).await["_commits"].clone();
    let held = held.as_array().unwrap();
    sent.as_array()
        .unwrap()
        .iter()
        .all(|head| held.contains(head))
}

async fn best(node: &Node) -> Value {
    run(node, "{ Score { best } }").await["Score"][0]["best"].clone()
}

#[cfg(feature = "pinc-hub")]
#[test]
fn a_node_without_the_type_parks_its_blocks_until_it_has_the_type() {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir().unwrap();
            // b's write reaches c over the collection's topic, through the hub.
            let (hub, _hub_task) = hub().await;
            let hubs = [hub];
            let a = node_on(&hubs, true, None).await;
            let b = node_on(&hubs, true, None).await;
            let c = node_on(&hubs, false, Some(dir.path())).await;

            let b_address = address(&b).await;
            replicate(&a, &b_address, |sender| authorize(&b, sender)).await;
            let a_address = address(&a).await;
            replicate(&b, &a_address, |sender| authorize(&a, sender)).await;
            let c_address = address(&c).await;
            replicate(&a, &c_address, |sender| authorize(&c, sender)).await;

            run(
                &a,
                r#"mutation { add_Score(input: {player: "ann", best: 5}) { _docID } }"#,
            )
            .await;
            eventually("b has the score", || async { best(&b).await == 5 }).await;

            let (left, right) = futures::join!(
                a.execute(r#"mutation { update_Score(input: {best: 9}) { best } }"#),
                b.execute(r#"mutation { update_Score(input: {best: 7}) { best } }"#),
            );
            assert!(!left.has_errors() && !right.has_errors());
            eventually("a and b converge on the greatest write", || async {
                best(&a).await == 9 && best(&b).await == 9
            })
            .await;

            run(
                &a,
                r#"mutation { add_Note(input: {text: "still here"}) { _docID } }"#,
            )
            .await;
            eventually("c has every block", || has_every_block(&a, &c)).await;
            assert_eq!(
                run(&c, "{ Note { text } }").await["Note"],
                serde_json::json!([{"text": "still here"}])
            );
            assert_eq!(
                run(&c, "{ Score { player } }").await["Score"],
                serde_json::json!([{"player": "ann"}]),
                "c merges the fields it has"
            );
            let hidden = c.execute("{ Score { best } }").await;
            assert!(
                format!("{:?}", hidden.errors).contains(r#"Cannot query field \"best\""#),
                "{:?}",
                hidden.errors
            );

            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
            c.shutdown().await.unwrap();
            drop(c);
            let c = Node::builder()
                .data_path(dir.path())
                .with_crdt(MaxRegister::new())
                .build()
                .await
                .unwrap();
            // The replay runs after the build returns. Until it is done the
            // field reads as the blocks merged so far give it: unset, then
            // the create's 5, then the update's 9, never anything else.
            let mut seen: Vec<Value> = Vec::new();
            let deadline = Instant::now() + Duration::from_secs(20);
            loop {
                let score = run(&c, "{ Score { player best } }").await["Score"][0].clone();
                assert_eq!(score["player"], "ann");
                let best = score["best"].clone();
                assert!(
                    [Value::Null, serde_json::json!(5), serde_json::json!(9)].contains(&best),
                    "{best}"
                );
                if seen.last() != Some(&best) {
                    seen.push(best.clone());
                }
                if best == 9 {
                    break;
                }
                assert!(Instant::now() < deadline, "never: the parked blocks merge");
                sleep().await;
            }
            let rank = |value: &Value| value.as_i64().unwrap_or(0);
            assert!(
                seen.windows(2).all(|pair| rank(&pair[0]) < rank(&pair[1])),
                "{seen:?}"
            );
            c.shutdown().await.unwrap();
        })
        .unwrap()
}

#[test]
fn a_parked_block_that_cannot_merge_does_not_hold_up_the_others() {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let a = node(true, None).await;
            let c = node(false, Some(dir.path())).await;
            let c_address = address(&c).await;
            replicate(&a, &c_address, |sender| authorize(&c, sender)).await;

            run(
                &a,
                r#"mutation { add_Score(input: {player: "ann", best: 5}) { _docID } }"#,
            )
            .await;
            for best in [9, 12] {
                run(
                    &a,
                    &format!(r#"mutation {{ update_Score(input: {{best: {best}}}) {{ best }} }}"#),
                )
                .await;
            }
            eventually("c has every block", || has_every_block(&a, &c)).await;

            a.shutdown().await.unwrap();
            c.shutdown().await.unwrap();
            drop(c);
            // This build's register refuses 12, the newest parked block: it
            // fails on its own and the older blocks merge without it.
            let c = Node::builder()
                .data_path(dir.path())
                .with_crdt(MaxRegister::rejecting(12))
                .build()
                .await
                .unwrap();
            eventually("the other parked blocks merge", || async {
                best(&c).await == 9
            })
            .await;
            c.shutdown().await.unwrap();
        })
        .unwrap()
}

/// A document whose only field is of a type the node lacks still exists on
/// it, so its parked block has a document to merge into once the node has
/// the type.
#[test]
fn a_document_of_parked_fields_only_merges_once_the_node_has_the_type() {
    edge::testing::edge()
        .block_on(async {
            let dir = tempfile::tempdir().unwrap();
            let a = node(true, None).await;
            let c = node(false, Some(dir.path())).await;
            let c_address = address(&c).await;
            replicate(&a, &c_address, |sender| authorize(&c, sender)).await;

            run(&a, r#"mutation { add_Score(input: {best: 5}) { _docID } }"#).await;
            eventually("c has every block", || has_every_block(&a, &c)).await;
            assert_eq!(
                run(&c, "{ Score { player } }").await["Score"],
                serde_json::json!([{"player": null}]),
                "c holds the document"
            );

            a.shutdown().await.unwrap();
            c.shutdown().await.unwrap();
            drop(c);
            let c = Node::builder()
                .data_path(dir.path())
                .with_crdt(MaxRegister::new())
                .build()
                .await
                .unwrap();
            eventually("the parked block merges", || async { best(&c).await == 5 }).await;
            c.shutdown().await.unwrap();
        })
        .unwrap()
}

trait ReplicateCallback<Fut>: FnOnce(String) -> Fut
where
    Fut: std::future::Future<Output = ()>,
{
}

impl<CallbackImplementation, Fut> ReplicateCallback<Fut> for CallbackImplementation
where
    Fut: std::future::Future<Output = ()>,
    CallbackImplementation: FnOnce(String) -> Fut + ?Sized,
{
}

trait EventuallyCallback<Fut>: FnMut() -> Fut
where
    Fut: std::future::Future<Output = bool>,
{
}

impl<CallbackImplementation, Fut> EventuallyCallback<Fut> for CallbackImplementation
where
    Fut: std::future::Future<Output = bool>,
    CallbackImplementation: FnMut() -> Fut + ?Sized,
{
}
