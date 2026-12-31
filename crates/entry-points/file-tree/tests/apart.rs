//! Two nodes that change one tree while they are apart and then sync (`defra.tree.apart`).

use std::time::{Duration, Instant};

use defra_node::{Node, PeerKeySource, PincConfig};
use file_tree::FileTree;
use identity::Did;
use rapidhash::{HashSetExt, RapidHashSet};

mod support;
use support::{all, caller, put, tree, xorshift};

fn pinc_config() -> PincConfig {
    PincConfig {
        peer_key: PeerKeySource::Store,
        bind: std::net::SocketAddr::from(([127, 0, 0, 1], 0)),
        ..Default::default()
    }
}

async fn sleep(duration: Duration) {
    edge::testing::edge().sleep(duration).await;
}

async fn node() -> Node {
    Node::builder()
        .with_pinc(pinc_config())
        .build()
        .await
        .unwrap()
}

async fn addr(node: &Node) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let addrs = node
            .p2p_system()
            .expect("p2p")
            .ops()
            .listen_addresses()
            .await
            .unwrap();
        if let Some(addr) = addrs.into_iter().find(|addr| addr.contains('@')) {
            return addr;
        }
        if Instant::now() >= deadline {
            panic!("no pinc listen address");
        }
        sleep(Duration::from_millis(100)).await;
    }
}

async fn connect(from: &Node, to: &Node) {
    let ops = from.p2p_system().expect("p2p").ops();
    let peer = to
        .p2p_system()
        .expect("p2p")
        .ops()
        .local_peer_id()
        .await
        .unwrap();
    let addr = addr(to).await;
    let deadline = Instant::now() + Duration::from_secs(10);
    ops.connect_peer(&addr).await.unwrap();
    loop {
        let peers = ops.connected_peers().await.unwrap();
        if peers.iter().any(|connected| connected.contains(&peer)) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("peer {peer} never connected");
        }
        sleep(Duration::from_millis(100)).await;
    }
}

/// `a` leaves `b` and refuses it until `a` connects again.
async fn keep_apart(a: &Node, b: &Node) {
    let addr_b = addr(b).await;
    a.p2p_system()
        .expect("p2p")
        .ops()
        .disconnect_peer(&addr_b)
        .await
        .unwrap();
}

/// `to` takes `Files` from `from`.
async fn share(from: &Node, to: &Node) {
    to.p2p_system()
        .expect("p2p")
        .ops()
        .add_collections(vec!["Files".to_string()])
        .await
        .unwrap();
    let addr = addr(to).await;
    from.p2p_system()
        .expect("p2p")
        .ops()
        .add_replicator(
            vec!["Files".to_string()],
            Some(&addr),
            Default::default(),
            Vec::new(),
            None,
        )
        .await
        .unwrap();
}

async fn sync(node: &Node, ids: Vec<String>) {
    node.p2p_system()
        .expect("p2p")
        .ops()
        .sync_documents("Files", ids, None)
        .await
        .unwrap();
}

async fn ids(node: &Node, who: &Did) -> Vec<String> {
    let response = node
        .with_identity(who.clone())
        .execute("query { Files { _docID } }")
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
    let mut ids: Vec<String> = response
        .data
        .as_ref()
        .and_then(|data| data.get("Files"))
        .and_then(serde_json::Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|row| row.get("_docID").and_then(serde_json::Value::as_str))
        .map(str::to_string)
        .collect();
    ids.sort();
    ids
}

/// Connects the two again and syncs every entry either of them holds, either way.
async fn sync_both(a: &Node, who_a: &Did, b: &Node, who_b: &Did) {
    connect(a, b).await;
    let mut all = ids(a, who_a).await;
    for id in ids(b, who_b).await {
        if !all.contains(&id) {
            all.push(id);
        }
    }
    sync(a, all.clone()).await;
    sync(b, all).await;
}

async fn below(
    tree: &FileTree<'_>,
    folder: String,
    prefix: String,
    seen: &mut RapidHashSet<String>,
    lines: &mut Vec<String>,
) {
    let mut stack = vec![(folder, prefix)];
    while let Some((folder, prefix)) = stack.pop() {
        for entry in tree.list(&folder, None, 1000).await.unwrap() {
            if !seen.insert(entry.id.clone()) {
                continue;
            }
            let path = format!("{prefix}/{}", entry.shown);
            lines.push(path.clone());
            if entry.folder {
                stack.push((entry.id.clone(), path));
            }
        }
    }
}

/// The whole tree as lines: every entry below the top by its shown path, and
/// every stray as `? name` with what is below it as `? name/..`; sorted.
async fn shown(tree: &FileTree<'_>) -> Vec<String> {
    let mut seen = RapidHashSet::new();
    let mut lines = Vec::new();
    below(tree, "/".to_string(), String::new(), &mut seen, &mut lines).await;
    for stray in tree.strays().await.unwrap() {
        let path = format!("? {}", stray.name);
        lines.push(path.clone());
        seen.insert(stray.id.clone());
        if stray.folder {
            below(tree, stray.id, path, &mut seen, &mut lines).await;
        }
    }
    lines.sort();
    lines
}

async fn settle(a: &FileTree<'_>, b: &FileTree<'_>, done: &[&str]) {
    let mut done: Vec<String> = done.iter().map(|line| line.to_string()).collect();
    done.sort();
    let deadline = Instant::now() + Duration::from_secs(30);
    loop {
        let (shown_a, shown_b) = (shown(a).await, shown(b).await);
        if shown_a == done && shown_b == done {
            return;
        }
        if Instant::now() >= deadline {
            panic!("a {shown_a:?}, b {shown_b:?}, expected {done:?}");
        }
        sleep(Duration::from_millis(200)).await;
    }
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn two_folders_moved_into_each_other_show_one_tree() {
    edge::testing::edge()
        .block_on(async {
            let a = node().await;
            let b = node().await;
            let who_a = caller();
            let who_b = caller();
            let ta = tree(&a, &who_a).await;
            let tb = tree(&b, &who_b).await;
            let one = ta.create_folder("/one").await.unwrap();
            let two = ta.create_folder("/two").await.unwrap();
            share(&a, &b).await;
            share(&b, &a).await;
            connect(&a, &b).await;
            settle(&ta, &tb, &["/one", "/two"]).await;
            keep_apart(&a, &b).await;

            ta.rename("/one", "/two/one").await.unwrap();
            tb.rename("/two", "/one/two").await.unwrap();
            sync_both(&a, &who_a, &b, &who_b).await;

            let (stray, inside) = if one.id < two.id {
                ("one", "two")
            } else {
                ("two", "one")
            };
            let stray = format!("? {stray}");
            let inside = format!("{stray}/{inside}");
            settle(&ta, &tb, &[stray.as_str(), inside.as_str()]).await;
            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_file_put_into_a_removed_folder_is_a_stray_on_both() {
    edge::testing::edge()
        .block_on(async {
            let a = node().await;
            let b = node().await;
            let who_a = caller();
            let who_b = caller();
            let ta = tree(&a, &who_a).await;
            let tb = tree(&b, &who_b).await;
            ta.create_folder("/gone").await.unwrap();
            share(&a, &b).await;
            share(&b, &a).await;
            connect(&a, &b).await;
            settle(&ta, &tb, &["/gone"]).await;
            keep_apart(&a, &b).await;

            ta.remove("/gone").await.unwrap();
            put(&tb, "/gone/lost.txt", b"lost").await;
            sync_both(&a, &who_a, &b, &who_b).await;

            settle(&ta, &tb, &["? lost.txt"]).await;
            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn one_name_taken_twice_stays_two_files_on_both() {
    edge::testing::edge()
        .block_on(async {
            let a = node().await;
            let b = node().await;
            let who_a = caller();
            let who_b = caller();
            let ta = tree(&a, &who_a).await;
            let tb = tree(&b, &who_b).await;
            ta.create_folder("/seed").await.unwrap();
            share(&a, &b).await;
            share(&b, &a).await;
            connect(&a, &b).await;
            settle(&ta, &tb, &["/seed"]).await;
            keep_apart(&a, &b).await;

            let bytes_a = xorshift(5, 100);
            let bytes_b = xorshift(6, 200);
            let fa = put(&ta, "/talk.wav", &bytes_a).await;
            let fb = put(&tb, "/talk.wav", &bytes_b).await;
            sync_both(&a, &who_a, &b, &who_b).await;

            let fa_first = fa.id < fb.id;
            let (small, large) = if fa_first { (fa, fb) } else { (fb, fa) };
            let (small_bytes, large_bytes): (&[u8], &[u8]) = if fa_first {
                (&bytes_a, &bytes_b)
            } else {
                (&bytes_b, &bytes_a)
            };
            let large_path = format!("/{}", file_tree::apart("talk.wav", &large.id));
            settle(&ta, &tb, &["/seed", "/talk.wav", &large_path]).await;

            for held in [&ta, &tb] {
                let by_name = held.find("/talk.wav").await.unwrap().expect("a file");
                assert_eq!(by_name.id, small.id);
                let apart = held.find(&large_path).await.unwrap().expect("a file");
                assert_eq!(apart.id, large.id);
                assert_eq!(all(held, "/talk.wav").await.as_slice(), small_bytes);
                assert_eq!(all(held, &large_path).await.as_slice(), large_bytes);
            }
            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
        })
        .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_rename_and_an_edit_of_one_file_both_stay() {
    edge::testing::edge()
        .block_on(async {
            let a = node().await;
            let b = node().await;
            let who_a = caller();
            let who_b = caller();
            let ta = tree(&a, &who_a).await;
            let tb = tree(&b, &who_b).await;
            let value = xorshift(7, 200 * 1024);
            put(&ta, "/a.txt", &value).await;
            share(&a, &b).await;
            share(&b, &a).await;
            connect(&a, &b).await;
            settle(&ta, &tb, &["/a.txt"]).await;
            // The bytes come with the first read, and an edit offline needs them.
            assert_eq!(all(&tb, "/a.txt").await, value);
            keep_apart(&a, &b).await;

            ta.rename("/a.txt", "/b.txt").await.unwrap();
            let edit = b"0123456789";
            let mut writer = tb.edit("/a.txt", 100_000, 100_010).await.unwrap();
            writer.write(edit.to_vec()).await.unwrap();
            writer.finish().await.unwrap();
            sync_both(&a, &who_a, &b, &who_b).await;

            settle(&ta, &tb, &["/b.txt"]).await;
            let expected = [&value[..100_000], edit, &value[100_010..]].concat();
            // The rename may arrive before the edit does.
            let deadline = Instant::now() + Duration::from_secs(30);
            for held in [&ta, &tb] {
                while all(held, "/b.txt").await != expected {
                    assert!(Instant::now() < deadline, "the edit did not arrive");
                    sleep(Duration::from_millis(200)).await;
                }
            }
            a.shutdown().await.unwrap();
            b.shutdown().await.unwrap();
        })
        .unwrap();
}
