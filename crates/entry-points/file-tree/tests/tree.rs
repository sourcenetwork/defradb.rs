//! A file tree kept in a collection, on a real node in memory.

use defra_node::{Node, QueryRequest};
use file_tree::{Entry, FileTree};
use identity::{Did, Identity as _, RawIdentity};

fn caller() -> Did {
    RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap())
        .unwrap()
        .did()
        .unwrap()
}

fn xorshift(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed | 1;
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.extend_from_slice(&state.to_le_bytes());
    }
    out.truncate(len);
    out
}

async fn tree(node: &Node, who: &Did) -> FileTree<'_> {
    node.with_identity(who.clone())
        .add_collection(&FileTree::sdl("Files"))
        .await
        .unwrap();
    FileTree::open(node.with_identity(who.clone()), "Files")
        .await
        .unwrap()
}

async fn put(tree: &FileTree<'_>, path: &str, bytes: &[u8]) -> Entry {
    let mut writer = tree.write(path).await.unwrap();
    for chunk in bytes.chunks(64 * 1024) {
        writer.write(chunk.to_vec()).await.unwrap();
    }
    writer.finish().await.unwrap()
}

async fn all(tree: &FileTree<'_>, path: &str) -> Vec<u8> {
    let mut reader = tree.read(path).await.unwrap();
    let mut bytes = Vec::new();
    loop {
        let chunk = reader.read(1024 * 1024).await.unwrap();
        if chunk.is_empty() {
            return bytes;
        }
        bytes.extend_from_slice(&chunk);
    }
}

#[test]
#[mantra_macros::req_test("defra.tree.file")]
fn a_file_is_written_read_and_found_by_its_path() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();
        tree.create_folder("/music/2026").await.unwrap();

        let path = "/music/2026/talk.wav";
        let value = xorshift(1, 300 * 1024);
        let written = put(&tree, path, &value).await;
        assert_eq!(all(&tree, path).await, value);

        let found = tree.find(path).await.unwrap().expect("the file is there");
        assert_eq!(found.id, written.id);
        assert_eq!(found.name, "talk.wav");
        assert_eq!(
            found.content.expect("a file holds content").size,
            300 * 1024
        );

        let other = xorshift(2, 10);
        let again = put(&tree, path, &other).await;
        assert_eq!(again.id, written.id);
        assert_eq!(all(&tree, path).await, other);
        assert_eq!(tree.list("/music/2026", None, 10).await.unwrap().len(), 1);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.file")]
fn an_edit_changes_a_part_of_a_file() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;

        let path = "/talk.wav";
        let value = xorshift(3, 300 * 1024);
        let written = put(&tree, path, &value).await;

        let mut edit = tree.edit(path, 100_000, 100_010).await.unwrap();
        edit.write(b"hello".to_vec()).await.unwrap();
        let edited = edit.finish().await.unwrap();

        let expected = [&value[..100_000], b"hello", &value[100_010..]].concat();
        assert_eq!(all(&tree, path).await, expected);
        assert_eq!(edited.id, written.id);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.path")]
fn a_path_that_leads_nowhere_or_through_a_file_is_refused() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();
        let a = put(&tree, "/a.txt", b"hello").await;

        let refused = tree
            .find("/none")
            .await
            .err()
            .expect("a path that leads nowhere is refused");
        assert_eq!(refused.to_string(), "no such file or folder: /none");

        let refused = tree
            .find("/a.txt/b")
            .await
            .err()
            .expect("a path through a file is refused");
        assert_eq!(refused.to_string(), "not a folder: /a.txt");

        let refused = tree
            .find("a")
            .await
            .err()
            .expect("a path without `/` is refused");
        assert_eq!(refused.to_string(), "not a path: a");

        let refused = tree
            .read("/music")
            .await
            .err()
            .expect("a folder is not read");
        assert_eq!(refused.to_string(), "not a file: /music");

        let refused = tree
            .list("/a.txt", None, 10)
            .await
            .err()
            .expect("a file is not listed");
        assert_eq!(refused.to_string(), "not a folder: /a.txt");

        assert!(tree.find("/").await.unwrap().is_none());

        let found = tree
            .find(&a.id)
            .await
            .unwrap()
            .expect("the entry by its ID");
        assert_eq!(found.id, a.id);
        assert_eq!(found.name, "a.txt");

        let refused = tree
            .find("bae-none/x")
            .await
            .err()
            .expect("a path from an ID that is no entry leads nowhere");
        assert_eq!(refused.to_string(), "no such file or folder: bae-none/x");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.list")]
fn listing_reads_one_folder_in_pages() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();
        tree.create_folder("/music/2026").await.unwrap();
        // A file below the folder listed, in a folder of its own.
        put(&tree, "/music/2026/deep.wav", b"deep").await;
        for index in (0..25).map(|i| (i * 7) % 25) {
            put(&tree, &format!("/music/f{index:02}"), b"x").await;
        }

        let mut files = Vec::new();
        let mut folders = Vec::new();
        let mut after: Option<String> = None;
        loop {
            let mut page = tree.list("/music", after.as_deref(), 10).await.unwrap();
            if page.is_empty() {
                break;
            }
            after = Some(page.last().unwrap().name.clone());
            for entry in page.drain(..) {
                if entry.folder {
                    folders.push(entry.name);
                } else {
                    files.push(entry.name);
                }
            }
        }

        let expected: Vec<String> = (0..25).map(|i| format!("f{i:02}")).collect();
        assert_eq!(files, expected);
        assert_eq!(folders, ["2026".to_string()]);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn one_name_twice_shows_the_second_apart() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/seed").await.unwrap();

        let mut ids = Vec::new();
        let query =
            "mutation($input: FilesMutationInputArg!) { add_Files(input: $input) { _docID } }";
        let held = put(&tree, "/seed/held", &xorshift(4, 100))
            .await
            .content
            .expect("a file holds content");
        for nonce in ["1", "2"] {
            let input = serde_json::json!({
                "name": "talk.wav",
                "parent": "",
                "folder": false,
                "content": { "hash": held.hash, "size": held.size },
                "nonce": nonce,
            });
            let request =
                QueryRequest::new(query).with_variables(serde_json::json!({ "input": input }));
            let response = node
                .with_identity(who.clone())
                .execute_request(request)
                .await;
            assert!(response.errors.is_empty(), "{:?}", response.errors);
            ids.push(
                response.data.unwrap()["add_Files"][0]["_docID"]
                    .as_str()
                    .unwrap()
                    .to_string(),
            );
        }
        put(&tree, "/a", b"a").await;
        put(&tree, "/z", b"z").await;

        let (smaller, larger) = if ids[0] < ids[1] {
            (ids[0].clone(), ids[1].clone())
        } else {
            (ids[1].clone(), ids[0].clone())
        };
        let apart = file_tree::apart("talk.wav", &larger);

        let page = tree.list("/", None, 2).await.unwrap();
        assert_eq!(page.len(), 3);
        assert_eq!(page[0].shown, "a");
        assert_eq!(page[1].shown, "talk.wav");
        assert_eq!(page[1].id, smaller);
        assert_eq!(page[2].shown, apart);
        assert_eq!(page[2].id, larger);

        assert_eq!(tree.find("/talk.wav").await.unwrap().unwrap().id, smaller);
        assert_eq!(
            tree.find(&format!("/{apart}")).await.unwrap().unwrap().id,
            larger
        );

        let next = tree
            .list("/", Some(page[2].name.as_str()), 2)
            .await
            .unwrap();
        assert_eq!(next.len(), 1);
        assert_eq!(next[0].shown, "z");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_name_that_is_taken_is_refused() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();

        let refused = tree
            .create_folder("/music")
            .await
            .err()
            .expect("a taken name is refused");
        assert_eq!(refused.to_string(), "already exists: /music");

        let refused = tree
            .write("/music")
            .await
            .err()
            .expect("a folder is not written");
        assert_eq!(refused.to_string(), "not a file: /music");

        let refused = tree
            .create_folder("/")
            .await
            .err()
            .expect("the top is no folder to make");
        assert_eq!(refused.to_string(), "already exists: /");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.shape")]
fn a_collection_without_the_fields_is_no_tree() {
    workers::block_on(async {
        let cases: [(&str, Option<&str>, &str); 4] = [
            ("Notes", Some("type Notes { name: String }"), "parent"),
            (
                "Notes",
                Some("type Notes { name: String parent: String folder: Boolean content: String }"),
                "content",
            ),
            (
                "Notes",
                Some("type Notes { name: String parent: String folder: Boolean content: Blob }"),
                "nonce",
            ),
            ("Nothing", None, "name"),
        ];
        for (collection, sdl, field) in cases {
            let node = Node::builder().build().await.unwrap();
            let who = caller();
            if let Some(sdl) = sdl {
                node.with_identity(who.clone())
                    .add_collection(sdl)
                    .await
                    .unwrap();
            }
            let refused = FileTree::open(node.with_identity(who.clone()), collection)
                .await
                .err()
                .expect("a collection without the fields is no tree");
            assert_eq!(
                refused.to_string(),
                format!("not a file tree. Collection: {collection}, Field: {field}")
            );
            node.shutdown().await.unwrap();
        }
    })
    .unwrap();
}
