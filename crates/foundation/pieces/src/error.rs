//! Errors of the pieces crate.

/// What can go wrong cutting pieces, addressing them, or reading a list.
#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum Error {
    /// A piece minimum below the floor the cutter works at.
    #[error("piece minimum {min} is below the {floor} byte floor")]
    MinTooSmall { min: u32, floor: u32 },
    /// A piece maximum above the ceiling one piece may reach.
    #[error("piece maximum {max} is above the {ceiling} byte ceiling")]
    MaxTooLarge { max: u32, ceiling: u32 },
    /// A minimum above the mean, or a mean above the maximum.
    #[error("piece sizes {min}/{avg}/{max} are not min <= avg <= max")]
    SizesUnordered { min: u32, avg: u32, max: u32 },
    /// A piece hash of the wrong width.
    #[error("a piece hash is 32 bytes, not {0}")]
    BadHashLength(usize),
    /// A CID that does not address a piece: not raw codec, or not BLAKE3-256.
    #[error("CID {0} does not address a piece")]
    NotPieceCid(String),
    /// A CID that does not address a piece list: not the DAG-CBOR codec, or not BLAKE3-256.
    #[error("CID {0} does not address a piece list")]
    NotListCid(String),
    /// A CID that does not name a value: not raw codec, not BLAKE3-256, or not
    /// the 32 bytes a value's digest is.
    #[error("CID {0} does not name a value")]
    NotValueCid(String),
    /// A piece of no bytes, or one longer than a piece may be.
    #[error("a piece of {len} bytes is not a piece length")]
    PieceLength { len: u32 },
    /// A piece that arrives out of order: a list is the value's pieces in the
    /// order the cutter emitted them.
    #[error("piece {index} does not follow the last piece of the list")]
    PieceOrder { index: u64 },
    /// A list written by a version this code does not read.
    #[error("piece list version {0} is not version 1")]
    UnknownVersion(u8),
    /// A list cut by a cutter, version, normalization or gear this build does not have.
    #[error("cannot re-cut a piece list cut by cutter {cutter} version {version} at normalization {normalization} over gear table {gear}")]
    UnknownCutter {
        cutter: String,
        version: u32,
        normalization: u32,
        gear: String,
    },
    /// Bytes that are not the canonical encoding of the list they read as, so one list has one root.
    #[error("a piece list is not the canonical DAG-CBOR encoding of the list it reads as")]
    NotCanonical,
    /// A list whose piece hash or piece codec this build does not read.
    #[error("a piece list names piece hash {hash} with codec {codec}, not blake3 with codec 85")]
    UnsupportedPieceFormat { hash: String, codec: u64 },
    /// Bytes that are not a DAG-CBOR map of this shape, or that end inside one.
    #[error("a piece list is not DAG-CBOR: {0}")]
    Cbor(String),
}

/// The crate's result.
pub type Result<T> = std::result::Result<T, Error>;
