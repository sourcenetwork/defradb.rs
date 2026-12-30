//! Content-defined pieces: a value cut where its own bytes say, and a DAG-CBOR list
//! of those pieces whose hash is the list's root, recording the cut it was made with.

pub mod cutter;
pub mod error;
pub mod hash;
mod inline;
pub mod list;
pub mod offset;
pub mod piece;
pub mod splice;
pub mod value_id;
pub mod writer;

pub use cutter::{
    CutSpec, CutterVersion, ListedSizes, PieceCutter, PieceSizes, CUTTER_FASTCDC,
    GEAR_FASTCDC_2020, MAX_SIZE_CEILING, MIN_SIZE_FLOOR, NORMALIZATION_L1,
};
pub use error::{Error, Result};
pub use hash::{ListRoot, PieceHash, LIST_CODEC};
pub use inline::{is_inline, INLINE_LIMIT};
pub use list::{Entry, PieceList, PieceListBuilder, Region, VERSION};
pub use offset::Offsets;
pub use piece::Piece;
pub use splice::PieceSplice;
pub use value_id::ValueId;
pub use writer::{PieceSink, PieceWriter};
