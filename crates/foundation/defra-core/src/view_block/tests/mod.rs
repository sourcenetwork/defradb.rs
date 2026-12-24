mod grouping;
mod header;
mod item;
mod leaf;
mod output;

use cid::Cid;
use multihash::Multihash;

use crate::block::{DAG_CBOR_CODEC, SHA2_256_CODE};

/// A CIDv1 over DAG-CBOR whose digest is 32 copies of `seed`.
fn cid(seed: u8) -> Cid {
    Cid::new_v1(DAG_CBOR_CODEC, digest(seed))
}

/// A CIDv0 whose digest is 32 copies of `seed`.
fn cid_v0(seed: u8) -> Cid {
    Cid::new_v0(digest(seed)).expect("a SHA2-256 digest")
}

fn digest(seed: u8) -> Multihash<64> {
    Multihash::wrap(SHA2_256_CODE, &[seed; 32]).expect("a digest")
}

fn view_block_error(error: crate::Error) -> super::ViewBlockError {
    match error {
        crate::Error::ViewBlock(error) => *error,
        other => panic!("expected a view block error, got {other:?}"),
    }
}
