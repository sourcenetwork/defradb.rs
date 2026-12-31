use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "db, p2p, p2p-adapter";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // A document only its own group may receive is never served to a peer
        // of the other group, and a document the peer may receive still is,
        // whether asked for by doc sync or by a CAR request, with a rooted
        // grant as well as without one.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed / INV_AllowedStillServed",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs PeerReadHeads, filter_authorized_doc_heads; crates/database/p2p/src/sync/coordinator/peer_read.rs may_serve_doc, may_serve_to; crates/database/p2p/src/sync/coordinator/event_handler/car.rs filter_car_response_blocks; crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::decide, DbPeerReadGate::answer; crates/database/db/src/peer_read/mod.rs may_receive, governs",
        model_ref: "MC_PeerReadValidator_{Green,Red_DocSyncSkipsCheck,Red_GrantSkipsCheck,Red_CachedVerdict,Red_SlowCountsAsYes}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A block of a governed collection that no document here owns is
        // refused, decided by whether the collection is governed, and a block
        // of a collection the check does not govern is still served.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed / INV_UngovernedBlockServed",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/car.rs trusted_block_is_refused, filter_car_response_blocks; crates/database/p2p/src/sync/coordinator/peer_read.rs governed_by_peer_read; crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::governs",
        model_ref: "MC_PeerReadValidator_{Green,Red_UnattributedServed,Red_UngovernedRefused}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A chunk collection's answers follow its parent collection: the
        // parent's documents decide, so a chunk of a document the peer may not
        // receive is refused and one of a document it may receive arrives.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed on a chunk collection",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::parent_of_chunk, DbPeerReadGate::parents_of_chunk_doc, DbPeerReadGate::answer",
        model_ref: "MC_PeerReadValidator_{Green,Red_ChunkAsksItself}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A request for a piece of a governed document's large value is judged
        // like that document: a document the peer may not receive has no piece
        // served, and one it may receive still has its pieces served.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed / INV_AllowedStillServed on pieces",
        axis: Tla,
        anchor: "crates/surfaces/p2p-adapter/src/pieces/server.rs PieceServer::answer, PieceServer::app_allows",
        model_ref: "MC_PeerReadValidator_{Green,Red_PieceSkipsCheck}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
