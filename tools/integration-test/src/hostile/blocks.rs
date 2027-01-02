//! The commits the `PushCommit` and `PushLosingUpdate` actions push, built outside any node from the
//! production block types.

use cid::Cid;
use crypto::keys::PrivateKey;
use defra_core::block::{
    Block, CompositeDeltaPayload, CrdtDelta, DAGLink, LwwDeltaPayload, Signature, SignatureHeader,
    SignatureType,
};
use document::{DocID, NormalValue};

pub struct Author {
    key: crypto::Secp256k1PrivateKey,
    pub did: String,
}

pub fn author(seed: u8) -> Author {
    let key = crypto::Secp256k1PrivateKey::from_bytes(&[seed; 32]).expect("a valid scalar");
    let did = crypto::public_key_from_string(
        crypto::KeyType::Secp256k1,
        &hex::encode(key.public_key().raw()),
    )
    .expect("public key parses")
    .did()
    .expect("public key has a DID")
    .to_string();
    Author { key, did }
}

/// The author whose DID is scenario identity `seed`, so a test can query the
/// document it signed as that identity.
pub fn identity_author(seed: u64) -> Author {
    let key =
        crypto::Secp256k1PrivateKey::from_bytes(&crate::scenario::identity::private_key(seed))
            .expect("a scenario identity is a valid secp256k1 scalar");
    Author {
        key,
        did: crate::scenario::identity::did(seed),
    }
}

const ACTIVE: u8 = 1;

pub struct Fields(Vec<(String, NormalValue)>);

impl Fields {
    pub fn new(fields: Vec<(String, NormalValue)>) -> Self {
        Self(fields)
    }
}

/// One commit as it goes on the wire: the blocks, children before the root,
/// and the document ID and creator the PushLog envelope claims for them.
pub struct Fragment {
    pub doc_id: String,
    pub creator: String,
    pub root: Cid,
    pub signature: Cid,
    pub blocks: Vec<(Cid, Vec<u8>)>,
}

/// A new document's genesis: one LWW block per field, linked from a
/// composite that `signer` signs.
pub fn genesis(fields: &Fields, version_id: &str, signer: &Author, priority: u64) -> Fragment {
    let mut blocks = Vec::new();
    let mut links = Vec::new();
    for (name, value) in &fields.0 {
        let field = Block::new(
            CrdtDelta::Lww(LwwDeltaPayload {
                field_name: name.clone(),
                priority: 1,
                collection_version_id: version_id.to_string(),
                data: cbor(value),
            }),
            vec![],
            vec![],
        );
        let (cid, bytes) = encode(&field);
        links.push(DAGLink::new(name.clone(), cid));
        blocks.push((cid, bytes));
    }

    let (root, signature) = composite(vec![], links, version_id, signer, priority, &mut blocks);
    Fragment {
        doc_id: DocID::new_v0(root).to_string(),
        creator: signer.did.clone(),
        root,
        signature,
        blocks,
    }
}

/// The document an update follows, as the node it is pushed to holds it.
pub struct Held {
    pub doc_id: String,
    pub version_id: String,
    /// The composite's heads, and the highest priority among them.
    pub composite: (Vec<Cid>, u64),
    /// The updated field's heads, and the lowest priority among them.
    pub field: (Vec<Cid>, u64),
}

/// An update of `field` in plaintext that names every head `held` has of it
/// as its parent, at a priority below theirs: the field keeps its value, and
/// its heads make way for this block. Returns its field block's CID too.
pub fn losing_update(
    held: &Held,
    field: &str,
    value: &NormalValue,
    signer: &Author,
) -> (Fragment, Cid) {
    let block = Block::new(
        CrdtDelta::Lww(LwwDeltaPayload {
            field_name: field.to_owned(),
            priority: held.field.1 - 1,
            collection_version_id: held.version_id.clone(),
            data: cbor(value),
        }),
        held.field.0.clone(),
        vec![],
    );
    let (cid, bytes) = encode(&block);
    let mut blocks = vec![(cid, bytes)];
    let (root, signature) = composite(
        held.composite.0.clone(),
        vec![DAGLink::new(field.to_owned(), cid)],
        &held.version_id,
        signer,
        held.composite.1 + 1,
        &mut blocks,
    );
    let fragment = Fragment {
        doc_id: held.doc_id.clone(),
        creator: signer.did.clone(),
        root,
        signature,
        blocks,
    };
    (fragment, cid)
}

/// Adds a composite over `links` that `signer` signs to `blocks`, and its
/// signature. Returns both CIDs.
fn composite(
    heads: Vec<Cid>,
    links: Vec<DAGLink>,
    version_id: &str,
    signer: &Author,
    priority: u64,
    blocks: &mut Vec<(Cid, Vec<u8>)>,
) -> (Cid, Cid) {
    let mut composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version_id.to_string(),
            priority,
            status: ACTIVE,
        }),
        heads,
        links,
    );
    let (signature, sig_bytes) = sign(&composite, &signer.key);
    blocks.push((signature, sig_bytes));
    composite.signature = Some(signature);
    let (root, root_bytes) = encode(&composite);
    blocks.push((root, root_bytes));
    (root, signature)
}

/// A signed composite update on top of `parent` with no field changes. It is
/// the owner's next head for the same document and carries no child block,
/// so a peer can push its root before the genesis it links.
pub fn empty_update(
    parent: &Fragment,
    version_id: &str,
    signer: &Author,
    priority: u64,
) -> Fragment {
    let mut composite = Block::new(
        CrdtDelta::Composite(CompositeDeltaPayload {
            collection_version_id: version_id.to_string(),
            priority,
            status: ACTIVE,
        }),
        vec![parent.root],
        vec![],
    );
    let (sig_cid, sig_bytes) = sign(&composite, &signer.key);
    let mut blocks = vec![(sig_cid, sig_bytes)];
    composite.signature = Some(sig_cid);
    let (root, root_bytes) = encode(&composite);
    blocks.push((root, root_bytes));

    Fragment {
        doc_id: parent.doc_id.clone(),
        creator: signer.did.clone(),
        root,
        signature: sig_cid,
        blocks,
    }
}

fn cbor(value: &NormalValue) -> Vec<u8> {
    let mut data = Vec::new();
    ciborium::into_writer(value, &mut data).expect("value encodes");
    data
}

fn encode(block: &Block) -> (Cid, Vec<u8>) {
    let bytes = block.to_dag_cbor().expect("block encodes");
    (
        defra_core::block::generate_cid_from_bytes(&bytes).expect("block CID"),
        bytes,
    )
}

/// The preimage is the block without its own signature link, which is what
/// the receiving node reconstructs to verify.
fn sign(block: &Block, key: &crypto::Secp256k1PrivateKey) -> (Cid, Vec<u8>) {
    let mut unsigned = block.clone();
    unsigned.signature = None;
    let preimage = unsigned.to_dag_cbor().expect("preimage encodes");
    let signature = Signature::new(
        SignatureHeader::new(
            SignatureType::ES256K,
            hex::encode(key.public_key().raw()).into_bytes(),
        ),
        key.sign(&preimage).expect("signs"),
    );
    let bytes = signature.to_dag_cbor().expect("signature encodes");
    (
        defra_core::block::generate_cid_from_bytes(&bytes).expect("signature CID"),
        bytes,
    )
}
