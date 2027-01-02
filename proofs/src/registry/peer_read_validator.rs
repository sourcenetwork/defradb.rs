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
        model_ref: "MC_PeerReadValidator_{Green,Red_DocSyncSkipsCheck,Red_GrantSkipsCheck,Red_CachedVerdict,Red_SlowCountsAsYes,Red_GovernedRefusesAll}.cfg",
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
    Property {
        // A collection's history, a follower document and a collection this
        // node cannot name are each asked of the check: the history goes out
        // only when the peer may receive some document of the collection, a
        // follower only when it may receive the document whose followers were
        // asked about and the follower itself, and an unknown collection never.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed on a history, a follower and an unknown collection",
        axis: Tla,
        anchor: "crates/database/p2p/src/sync/coordinator/event_handler/branchable_sync.rs handle_branchable_sync_request; crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs following_doc_ids; crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::answer",
        model_ref: "MC_PeerReadValidator_{Green,Red_HistorySkipsCheck,Red_FollowerSkipsCheck,Red_FollowerOfRefused,Red_UnknownCollectionServed}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // An old document id this node still maps is resolved to the
        // document's current id before the check is asked, so the check judges
        // one document under one id.
        family: "Peer read validator",
        name: "INV_NoRefusedDocumentServed when a document is asked for by an old id",
        axis: Tla,
        anchor: "crates/database/db/src/peer_read/mod.rs may_receive; crates/database/db/src/merge/governance/view.rs canonical_doc_id",
        model_ref: "MC_PeerReadValidator_{Green,Red_OldIdAsSent}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // One reply has one budget for the check's questions, spent only on the
        // questions themselves: a validator that never answers spends no more
        // than that budget, the rest of what the validator governs is refused
        // without asking, and a collection the check does not govern is still
        // served.
        family: "Peer read validator",
        name: "INV_ReplyInTime / INV_NoAskAfterSpent on one reply's budget",
        axis: Tla,
        anchor: "crates/database/p2p/src/access/peer_read.rs ReplyBudget; crates/database/p2p/src/sync/coordinator/peer_read.rs reply_budget, may_serve_to, governed_by_peer_read; crates/surfaces/p2p-adapter/src/peer_read_gate.rs DbPeerReadGate::decide",
        model_ref: "MC_PeerReadValidator_{Green,Red_PerQuestionBudget,Red_SpentRefusesUngoverned}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // A reply asks the check about a document once: the answer it keeps is
        // used for the next document of the reply that names the same one, and
        // costs nothing.
        family: "Peer read validator",
        name: "INV_OneAskPerReply on a repeated document",
        axis: Tla,
        anchor: "crates/database/p2p/src/access/peer_read.rs ReplyBudget::ask, ReplyBudget::answered; crates/database/p2p/src/sync/coordinator/event_handler/doc_sync.rs PeerReadHeads",
        model_ref: "MC_PeerReadValidator_{Green,Red_AskAgain}.cfg",
        tiers: &[Boundary],
        bound_by: "",
    },
];
