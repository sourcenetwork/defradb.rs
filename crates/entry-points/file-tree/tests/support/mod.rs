//! What the tests of a file tree share: a caller, bytes, a tree on a node.

use defra_node::Node;
use file_tree::{Entry, FileTree};
use identity::{Did, Identity as _, RawIdentity};

pub fn caller() -> Did {
    RawIdentity::from_ed25519(crypto::generate_ed25519().unwrap())
        .unwrap()
        .did()
        .unwrap()
}

pub fn xorshift(seed: u64, len: usize) -> Vec<u8> {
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

pub async fn tree<'n>(node: &'n Node, who: &Did) -> FileTree<'n> {
    node.with_identity(who.clone())
        .add_collection(&FileTree::sdl("Files"))
        .await
        .unwrap();
    FileTree::open(node.with_identity(who.clone()), "Files")
        .await
        .unwrap()
}

pub async fn put(tree: &FileTree<'_>, path: &str, bytes: &[u8]) -> Entry {
    let mut writer = tree.write(path).await.unwrap();
    for chunk in bytes.chunks(64 * 1024) {
        writer.write(chunk.to_vec()).await.unwrap();
    }
    writer.finish().await.unwrap()
}

pub async fn all(tree: &FileTree<'_>, path: &str) -> Vec<u8> {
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
