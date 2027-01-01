//! A group's member tree: a prolly tree from each member's docID to its leaf
//! hash, its nodes named as the prolly-node store names them (raw codec,
//! SHA-256 of the node's encoding).

use std::sync::Arc;

use cid::multihash::Multihash;
use cid::Cid;
use defra_core::view_block::{member_entry, DocIdBytes, ReadHeads};
use prolly::{Hash, Node};
use rapidhash::RapidHashMap;

use crate::error::{Error, Result};

/// The multicodec of raw bytes.
const RAW: u64 = 0x55;
/// The multihash code of SHA-256.
const SHA2_256: u64 = 0x12;

/// A built member tree: its root's CID and every node, encoded, by CID.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MemberTree {
    /// The root node's CID; `None` for a tree with no member.
    pub root: Option<Cid>,
    /// Every node of the tree: its CID and its encoding.
    pub nodes: Vec<(Cid, Vec<u8>)>,
}

impl MemberTree {
    /// The member tree of `members`, each a docID's UUID bytes and the heads
    /// of the fields the view reads, in any order.
    pub async fn build(members: &[(DocIdBytes, &ReadHeads)]) -> Result<Self> {
        let mut entries = members
            .iter()
            .map(|(doc, heads)| member_entry(*doc, heads))
            .collect::<defra_core::Result<Vec<_>>>()?;
        entries.sort();
        let mut store = Collect::default();
        let tree = prolly::tree::Tree::build(&mut store, prolly::tree::DEFAULT_TARGET, entries)
            .await
            .map_err(Error::MemberTree)?;
        let nodes = store
            .nodes
            .into_iter()
            .map(|(hash, node)| (node_cid(&hash), node.encode()))
            .collect();
        Ok(Self {
            root: tree.root().map(|hash| node_cid(&hash)),
            nodes,
        })
    }
}

/// The CID of the node `hash` names: CIDv1, raw codec, SHA-256.
pub fn node_cid(hash: &Hash) -> Cid {
    let digest = Multihash::<64>::wrap(SHA2_256, &hash.0).expect("a 32-byte digest fits in 64");
    Cid::new_v1(RAW, digest)
}

/// A store that keeps every node a build writes.
#[derive(Default)]
struct Collect {
    nodes: RapidHashMap<Hash, Arc<Node>>,
}

impl prolly::Store for Collect {
    async fn get(&self, hash: &Hash) -> prolly::Result<Option<Arc<Node>>> {
        Ok(self.nodes.get(hash).cloned())
    }

    async fn put(&mut self, node: Node) -> prolly::Result<Hash> {
        let hash = node.hash();
        self.nodes.entry(hash).or_insert_with(|| Arc::new(node));
        Ok(hash)
    }
}
