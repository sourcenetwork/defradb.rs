use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, http";

// A value sent in parts, committed once, and named by a write. The bytes are
// only their positions here: where a piece ends is `Piece cutting`, and how it
// is stored is `Piece store`. What is modeled is which parts the node takes,
// when an upload may be committed, when it ends, and who may name the value.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Parts arrive late, twice, out of order, two at once or too long; the
        // connection drops in the middle of one. What is stored stays the
        // value's first bytes, so a client goes on from the count it is given.
        family: "Blob upload",
        name: "TakenIsAPrefix — whatever parts a client sends, the bytes an upload took are the value's first bytes, each once and in order, and never more than it declared",
        axis: Tla,
        anchor: "crates/database/db/src/write/blob_upload.rs BlobUploads::part",
        model_ref: "MC_BlobUpload_{Green,Red_NoOffsetCheck,Red_TwoParts,Red_PastTheEnd}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Blob upload",
        name: "CommittedIsWhole / CommitsOnce — a commit succeeds only once every declared byte is in, and only once per upload",
        axis: Tla,
        anchor: "crates/database/db/src/write/blob_upload.rs BlobUploads::commit",
        model_ref: "MC_BlobUpload_{Green,Red_CommitEarly,Red_CommitTwice}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Pieces are shared by content, so knowing a hash must not be a way to
        // read the bytes: the record of an upload names its uploader.
        family: "Blob upload",
        name: "OnlyTheUploader — a document names an uploaded value only when its own writer uploaded it",
        axis: Tla,
        anchor: "crates/database/db/src/write/blob_claim.rs claim_blobs",
        model_ref: "MC_BlobUpload_{Green,Red_AnyoneNames}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "Blob upload",
        name: "BusyIsNotIdle / Commits — an upload never ends as idle while a part is arriving, and a client that keeps sending gets its value committed however its connection drops, as long as the drops end",
        axis: Tla,
        anchor: "crates/database/db/src/write/blob_upload.rs BlobUploads",
        model_ref: "MC_BlobUpload_{Green,Green_Live,Red_IdleWhileBusy}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
