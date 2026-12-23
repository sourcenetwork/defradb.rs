use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str =
    "p2p (the pull's messages), defra-pinc (the pull's stream protocol), prolly";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Lean models the node request and its reply field by field, the
        // `Signature` key skipped when empty, given the CBOR codec contract
        // `ViewSyncMessages` states; the responder's page over an abstract
        // `NodeSource`; and the requester's checks of a reply in
        // `Pull::fetch` with the hash check of `RemoteWalk::accept`. It
        // trusts that `node_hash` reads back what `node_cid` writes and that
        // a node's hash is a function of its bytes. The frame limits and
        // deadlines are not modeled.
        family: "Prolly pull messages",
        name: "keys_canonical / NodeRequest.ofWire_toWire / NodeReply.ofWire_toWire / decode_encode_request / decode_encode_reply / encode_inj_request / encode_inj_reply / NodeRequest.preimage_unsigned / NodeReply.preimage_sig / request_heard_binds_sender / serve_refuses_too_many / answer_within_or_single / page_prefix / page_held / page_starts / page_empty_iff / page_takes_all / receive_taken_prefix / receive_taken_hashes / receive_taken_progress / receive_taken_nodup / receive_refuses_bad_bytes / receive_refuses_unasked / honest_page_taken / fetch_all",
        axis: Lean,
        anchor: "crates/database/p2p/src/message/prolly.rs ProllyNodeRequest, ProllyNodeReply; crates/database/p2p/src/message/signed.rs encode_signed, decode_signed, signing_bytes; crates/database/pinc/src/prolly_pull/mod.rs MAX_NODES_PER_REQUEST, NODE_PAGE_BYTES, node_cid, node_hash, NodeSource; crates/database/pinc/src/prolly_pull/serve.rs PullHandler::serve, page; crates/database/pinc/src/prolly_pull/pull.rs Pull::fetch; crates/foundation/prolly/src/remote_walk.rs RemoteWalk::accept; crates/foundation/prolly/src/remote_walk/check.rs check",
        model_ref: "ProllyPullMessages (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/message/prolly.rs every_message_reads_back_with_its_keys_in_canonical_order, the_signed_bytes_are_the_message_without_its_signature_key, a_message_without_its_signature_key_reads_back_unsigned; crates/database/pinc/src/prolly_pull/mod.rs a_node_cid_reads_back_as_its_hash; crates/database/pinc/src/prolly_pull/serve.rs a_page_is_a_run_from_the_front_within_its_bytes, a_first_node_past_the_budget_still_goes_alone, a_page_stops_before_a_node_the_source_lacks, a_request_for_too_many_nodes_is_refused; crates/database/pinc/src/tests/prolly_pull.rs one_changed_leaf_fetches_one_path, a_badly_signed_node_request_is_never_answered",
    },
];
