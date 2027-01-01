//! Moves, copies and removals in a file tree, and the rings they leave.

use defra_node::{Node, QueryRequest};
use file_tree::FileTree;
use identity::Did;
use serde_json::json;

mod support;
use support::{all, caller, put, tree, xorshift};

/// Sets the parent of an entry through GraphQL, as another machine would.
async fn set_parent(node: &Node, who: &Did, id: &str, parent: &str) {
    let query = "mutation($ids: [ID!]!, $input: FilesMutationInputArg!) { update_Files(docID: $ids, input: $input) { _docID } }";
    let request = QueryRequest::new(query)
        .with_variables(json!({ "ids": [id], "input": { "parent": parent } }));
    let response = node
        .with_identity(who.clone())
        .execute_request(request)
        .await;
    assert!(response.errors.is_empty(), "{:?}", response.errors);
}

/// Two folders at the top that are each other's parent: the smaller ID and the larger.
async fn ring(node: &Node, who: &Did, tree: &FileTree<'_>) -> (String, String) {
    let one = tree.create_folder("/one").await.unwrap();
    let two = tree.create_folder("/two").await.unwrap();
    set_parent(node, who, &one.id, &two.id).await;
    set_parent(node, who, &two.id, &one.id).await;
    if one.id < two.id {
        (one.id, two.id)
    } else {
        (two.id, one.id)
    }
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_move_keeps_what_is_below_and_the_id() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();
        let year = tree.create_folder("/music/2026").await.unwrap();
        let value = xorshift(1, 300 * 1024);
        let written = put(&tree, "/music/2026/talk.wav", &value).await;

        let moved = tree.rename("/music/2026", "/old").await.unwrap();
        assert_eq!(moved.id, year.id);
        assert_eq!(tree.find("/old").await.unwrap().unwrap().id, year.id);

        let found = tree.find("/old/talk.wav").await.unwrap().unwrap();
        assert_eq!(found.id, written.id);
        assert_eq!(all(&tree, "/old/talk.wav").await, value);

        let refused = tree
            .find("/music/2026")
            .await
            .expect_err("the old path leads nowhere");
        assert_eq!(refused.to_string(), "no such file or folder: /music/2026");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_folder_is_not_moved_into_itself() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/a").await.unwrap();
        tree.create_folder("/a/b").await.unwrap();
        tree.create_folder("/a/b/c").await.unwrap();

        for to in ["/a/b/c/a", "/a/x"] {
            let refused = tree
                .rename("/a", to)
                .await
                .expect_err("a folder is not moved into itself");
            assert_eq!(
                refused.to_string(),
                "a folder can not be moved into itself: /a"
            );
        }
        assert!(tree.find("/a/b/c").await.unwrap().is_some());

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_name_is_free_again_after_a_move_and_a_removal() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;

        let fresh = tree.create_folder("/new").await.unwrap();
        tree.rename("/new", "/music").await.unwrap();
        let again = tree.create_folder("/new").await.unwrap();
        assert_ne!(again.id, fresh.id);

        let before = put(&tree, "/a.txt", b"x").await;
        tree.remove("/a.txt").await.unwrap();
        let after = put(&tree, "/a.txt", b"x").await;
        assert_ne!(after.id, before.id);
        assert_eq!(all(&tree, "/a.txt").await, b"x".to_vec());

        let folder = tree.create_folder("/empty").await.unwrap();
        tree.remove("/empty").await.unwrap();
        let remade = tree.create_folder("/empty").await.unwrap();
        assert_ne!(remade.id, folder.id);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_move_onto_a_taken_name_is_refused() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        put(&tree, "/a", b"a").await;
        put(&tree, "/b", b"b").await;

        let refused = tree
            .rename("/a", "/b")
            .await
            .expect_err("a taken name is refused");
        assert_eq!(refused.to_string(), "already exists: /b");

        let same = tree.find("/a").await.unwrap().unwrap();
        assert_eq!(tree.rename("/a", "/a").await.unwrap(), same);

        let refused = tree
            .copy("/a", "/b")
            .await
            .expect_err("a taken name is refused");
        assert_eq!(refused.to_string(), "already exists: /b");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.move")]
fn a_copy_names_the_same_bytes() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;

        let value = xorshift(5, 300 * 1024);
        let first = put(&tree, "/a", &value).await;
        let second = tree.copy("/a", "/b").await.unwrap();
        assert_ne!(second.id, first.id);
        assert_eq!(second.content, first.content);

        let other = xorshift(6, 10);
        put(&tree, "/b", &other).await;
        assert_eq!(all(&tree, "/a").await, value);
        assert_eq!(all(&tree, "/b").await, other);

        tree.create_folder("/music").await.unwrap();
        let refused = tree
            .copy("/music", "/m")
            .await
            .expect_err("a folder is not copied");
        assert_eq!(refused.to_string(), "not a file: /music");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.remove")]
fn a_full_folder_goes_only_when_asked() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/music").await.unwrap();
        tree.create_folder("/music/2026").await.unwrap();
        put(&tree, "/music/2026/talk.wav", b"wav").await;
        put(&tree, "/music/a", b"a").await;

        let refused = tree
            .remove("/music")
            .await
            .expect_err("a full folder stays");
        assert_eq!(refused.to_string(), "folder is not empty: /music");

        tree.remove_all("/music").await.unwrap();
        assert!(tree.list("/", None, 10).await.unwrap().is_empty());
        assert!(tree.strays().await.unwrap().is_empty());

        let refused = tree.remove("/").await.expect_err("the top is no entry");
        assert_eq!(refused.to_string(), "the top of the tree stays: /");

        let refused = tree
            .rename("/", "/x")
            .await
            .expect_err("the top is no entry");
        assert_eq!(refused.to_string(), "the top of the tree stays: /");

        let refused = tree.remove_all("/").await.expect_err("the top is no entry");
        assert_eq!(refused.to_string(), "the top of the tree stays: /");

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn what_was_put_into_a_removed_folder_is_a_stray() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        tree.create_folder("/gone").await.unwrap();
        let gone = tree.find("/gone").await.unwrap().unwrap();
        tree.remove("/gone").await.unwrap();

        let value = xorshift(7, 100);
        let held = put(&tree, "/seed", &value)
            .await
            .content
            .expect("a file holds content");
        let query =
            "mutation($input: [FilesMutationInputArg!]!) { add_Files(input: $input) { _docID } }";
        let input = json!({
            "name": "lost.txt",
            "parent": gone.id,
            "folder": false,
            "content": { "hash": held.hash, "size": held.size },
            "nonce": "1",
        });
        let request = QueryRequest::new(query).with_variables(json!({ "input": [input] }));
        let response = node
            .with_identity(who.clone())
            .execute_request(request)
            .await;
        assert!(response.errors.is_empty(), "{:?}", response.errors);
        let id = response.data.unwrap()["add_Files"][0]["_docID"]
            .as_str()
            .unwrap()
            .to_string();

        let strays = tree.strays().await.unwrap();
        assert_eq!(strays.len(), 1);
        assert_eq!(strays[0].id, id);

        assert_eq!(all(&tree, &id).await, value);
        tree.rename(&id, "/back.txt").await.unwrap();
        assert_eq!(tree.find("/back.txt").await.unwrap().unwrap().id, id);
        assert!(tree.strays().await.unwrap().is_empty());

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_ring_shows_its_smallest_folder_apart() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        let (smaller, larger) = ring(&node, &who, &tree).await;

        let strays = tree.strays().await.unwrap();
        assert_eq!(strays.len(), 1);
        assert_eq!(strays[0].id, smaller);

        let inside = tree.list(&smaller, None, 10).await.unwrap();
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].id, larger);

        tree.rename(&larger, "/out").await.unwrap();
        let out = tree.find("/out").await.unwrap().unwrap();
        assert_eq!(out.id, larger);
        assert_eq!(out.parent, "");
        let top = tree.list("/", None, 10).await.unwrap();
        assert!(top.iter().any(|entry| entry.id == smaller));
        assert!(top.iter().any(|entry| entry.id == larger));
        assert!(tree.list(&smaller, None, 10).await.unwrap().is_empty());
        assert!(tree.strays().await.unwrap().is_empty());

        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_folder_of_a_ring_moves_within_what_is_shown() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        {
            let tree = tree(&node, &who).await;
            let (a, b) = ring(&node, &who, &tree).await;
            tree.create_folder(&format!("{a}/c")).await.unwrap();

            tree.rename(&b, &format!("{a}/c/b")).await.unwrap();
            assert!(tree.strays().await.unwrap().is_empty());
            let top = tree.list("/", None, 10).await.unwrap();
            assert_eq!(top.len(), 1);
            assert_eq!(top[0].id, a);
            let in_a = tree.list(&a, None, 10).await.unwrap();
            assert_eq!(in_a.len(), 1);
            assert_eq!(in_a[0].name, "c");
            let c = in_a[0].id.clone();
            let in_c = tree.list(&c, None, 10).await.unwrap();
            assert_eq!(in_c.len(), 1);
            assert_eq!(in_c[0].id, b);
        }
        node.shutdown().await.unwrap();

        let node = Node::builder().build().await.unwrap();
        let tree = tree(&node, &who).await;
        let (a, b) = ring(&node, &who, &tree).await;
        let refused = tree
            .rename(&a, &format!("{b}/x"))
            .await
            .expect_err("the stray is shown above the other");
        assert_eq!(
            refused.to_string(),
            format!("a folder can not be moved into itself: {a}")
        );
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.remove")]
fn a_removal_leaves_the_folder_the_removed_one_is_shown_in() {
    workers::block_on(async {
        for with_all in [false, true] {
            let node = Node::builder().build().await.unwrap();
            let who = caller();
            {
                let tree = tree(&node, &who).await;
                let (outer, inner) = ring(&node, &who, &tree).await;
                put(&tree, &format!("{outer}/keep.wav"), b"keep").await;
                if with_all {
                    put(&tree, &format!("{inner}/talk.wav"), b"talk").await;
                    tree.remove_all(&inner).await.unwrap();
                } else {
                    tree.remove(&inner).await.unwrap();
                }

                let strays = tree.strays().await.unwrap();
                assert_eq!(strays.len(), 1);
                assert_eq!(strays[0].id, outer);
                let left = tree.list(&outer, None, 10).await.unwrap();
                assert_eq!(left.len(), 1);
                assert_eq!(left[0].name, "keep.wav");
                assert_eq!(all(&tree, &format!("{outer}/keep.wav")).await, b"keep");
            }
            node.shutdown().await.unwrap();
        }
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_stray_moves_into_a_folder_and_is_removed() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        {
            let tree = tree(&node, &who).await;
            let (smaller, larger) = ring(&node, &who, &tree).await;
            tree.create_folder("/box").await.unwrap();

            let refused = tree
                .remove(&smaller)
                .await
                .expect_err("the stray is not empty");
            assert_eq!(
                refused.to_string(),
                format!("folder is not empty: {smaller}")
            );

            tree.rename(&smaller, "/box/in").await.unwrap();
            assert!(tree.strays().await.unwrap().is_empty());
            assert_eq!(tree.find("/box/in").await.unwrap().unwrap().id, smaller);
            let inside = tree.list(&smaller, None, 10).await.unwrap();
            assert_eq!(inside.len(), 1);
            assert_eq!(inside[0].id, larger);
        }
        node.shutdown().await.unwrap();

        let node = Node::builder().build().await.unwrap();
        let tree = tree(&node, &who).await;
        let (smaller, _) = ring(&node, &who, &tree).await;
        tree.remove_all(&smaller).await.unwrap();
        assert!(tree.list("/", None, 10).await.unwrap().is_empty());
        assert!(tree.strays().await.unwrap().is_empty());
        node.shutdown().await.unwrap();
    })
    .unwrap();
}

#[test]
#[mantra_macros::req_test("defra.tree.apart")]
fn a_rename_in_place_moves_nothing_else() {
    workers::block_on(async {
        let node = Node::builder().build().await.unwrap();
        let who = caller();
        let tree = tree(&node, &who).await;
        let (a, b) = ring(&node, &who, &tree).await;
        let inside = tree.list(&a, None, 10).await.unwrap();
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].id, b);
        let name = inside[0].name.clone();

        tree.rename(&format!("{a}/{name}"), &format!("{a}/other"))
            .await
            .unwrap();
        let renamed = tree.find(&format!("{a}/other")).await.unwrap().unwrap();
        assert_eq!(renamed.id, b);
        assert_eq!(renamed.name, "other");
        let strays = tree.strays().await.unwrap();
        assert_eq!(strays.len(), 1);
        assert_eq!(strays[0].id, a);

        node.shutdown().await.unwrap();
    })
    .unwrap();
}
