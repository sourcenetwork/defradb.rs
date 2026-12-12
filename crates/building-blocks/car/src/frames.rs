//! zstd framing: the CAR stream cut at section boundaries into frames, and the
//! reader that decompresses them one at a time.
//!
//! Each frame is a whole zstd frame with its content checksum on, so a damaged
//! frame is refused rather than silently decompressed. Frames are independent,
//! so [`FrameReader`] decompresses them one at a time as their bytes arrive, and
//! each item it yields is exactly one frame's sizes. Fed the frames from a seek
//! table offset on, it yields the CAR stream from that frame on: a resume. The
//! table itself stays with the caller, since it describes every frame of the
//! file and a resumed reader sees only the rest.
//!
//! A section is handed over whole, so a frame is cut only between sections: the
//! writer closes a frame before it starts a section that would not fit, and the
//! reader refuses a frame that ends inside one. The seek table is in
//! [`seek_table`].

mod decoder;
pub mod seek_table;
mod writer;

pub use decoder::FrameReader;
pub use seek_table::{
    EntryFingerprint, FrameOffsets, SeekTable, SeekTableEntry, DESCRIPTOR, ENTRY_LEN, FOOTER_LEN,
    SEEKABLE_MAGIC, SKIPPABLE_HEADER_LEN, SKIPPABLE_MAGIC,
};
pub use writer::FrameWriter;
