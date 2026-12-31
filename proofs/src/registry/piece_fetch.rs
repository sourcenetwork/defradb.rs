use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "storage, p2p-adapter";

// The client treating a value's pieces as tokens and the server's ownership
// record as a set of triples is a boundary: what a piece's bytes are is
// `Piece layout` and what a read does over a value's range is `Piece range`.
// What is modeled here is the fetch of a large value's pieces from peers:
// the server checks the asking peer may read
// the document and holds an ownership record for the (document, piece)
// before it sends bytes, the client verifies an answer against the piece's
// hash and stores good bytes with the ownership record in one commit, a read
// counts only the pieces owned for its own document, fetches are bounded by
// SLOTS and shared between reads, a peer that sent bad bytes is never asked
// again, and a waiting fetch times out; and with only the client's own steps
// sure to happen every read ends, answered or failed as unavailable.
pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // The server's two checks and the client's one: bytes go only to a
        // peer that may read the document and only for a (document, piece) the
        // server holds an ownership record for, and the client stores no bad
        // bytes. The model turns each guard off in its own red config. The
        // server checks access in `allows` and the record in `answer_stored`; a
        // write leaves the record with `set_piece_owner`, one for a value's whole
        // list where the model has one for each piece; `put_verified` is the
        // client's check.
        family: "Piece fetch",
        name: "ServedOnlyToReaders / ServedOnlyOwned / StoredIsVerified — the server never sends bytes for a document the asking peer could not read at that moment, never sends bytes for a (document, piece) it holds no ownership record for, and the client verifies every answer against the piece's hash before it stores it",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pieces/server.rs allows, answer_stored; crates/surfaces/p2p-adapter/src/read_gate.rs may_read; crates/database/db/src/docid/map.rs set_piece_owner, owns_pieces; crates/engine/storage/src/stores/piece_store.rs put_verified",
        model_ref: "MC_PieceFetch_{Green,Red_NoAccessCheck,Red_NoOwnershipCheck,Red_NoVerify}.cfg",
        tiers: &[Boundary],
        bound_by: "crates/surfaces/p2p-adapter/src/pieces/server_tests.rs a_peer_without_access_is_refused_with_the_same_text, access_revoked_between_two_requests_refuses_the_second, an_allowed_document_without_an_ownership_record_is_missing",
    },
    Property {
        // The client's bookkeeping: an ownership record never names bytes the
        // client lacks, so a crash between two commits is caught; a read that
        // answered holds every piece owned for ITS document and never counts
        // the other document's pieces; and at most SLOTS fetches run at once,
        // one per (document, piece), with a peer that sent bad bytes never
        // asked again.
        family: "Piece fetch",
        name: "OwnedIsStored / ReadIsWhole / SlotsBounded / OneFetchPerPiece / LiarNotAskedAgain — good bytes and the ownership record land in one commit, so no ownership record names bytes the client does not hold; a read that answered had every piece owned for its own document; at most SLOTS fetches run at once, two reads missing one piece share one fetch, and a peer that sent bad bytes is never asked for a piece again",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/piece_store.rs put_verified",
        model_ref: "MC_PieceFetch_{Green,Red_RecordBeforeBytes,Red_OtherDocsBytesCount,Red_NoSlotLimit,Red_NoSharedFetch,Red_AskLiarAgain}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // With only the client's own steps sure to happen, every waiting fetch
        // times out and moves on, so every read ends: answered with its own pieces or failed as unavailable,
        // never left running forever and never answered with missing or wrong
        // bytes.
        family: "Piece fetch",
        name: "EveryReadEnds — with only the client's own steps sure to happen, every read ends answered or failed as unavailable, never left running forever",
        axis: Tla,
        anchor: "crates/engine/storage/src/stores/piece_store.rs put_verified",
        model_ref: "MC_PieceFetch_{Green_Live,Red_NoDeadline}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
