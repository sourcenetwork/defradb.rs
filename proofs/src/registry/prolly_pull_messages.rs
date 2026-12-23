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
        // trusts that `node_hash` reads back what `node_cid` writes, that
        // a node's hash is a function of its bytes, and that a reply's
        // envelope fits `REPLY_ENVELOPE_BYTES`. It models the node cap that
        // keeps every page of nodes within `NODE_PAGE_BYTES` and its reply
        // within `MAX_PULL_REPLY`, the block cap that keeps a lone block within
        // `MAX_MESSAGE_SIZE` and its reply within `MAX_PULL_BLOCK_REPLY`, and the one error (`PullUnanswered`) every bad
        // reply but an empty page fails the pull with. The four-byte frame,
        // `MAX_PULL_REQUEST` and the deadlines are not modeled.
        family: "Prolly pull messages",
        name: "keys_canonical / NodeRequest.ofWire_toWire / NodeReply.ofWire_toWire / decode_encode_request / decode_encode_reply / encode_inj_request / encode_inj_reply / NodeRequest.preimage_unsigned / NodeReply.preimage_sig / request_heard_binds_sender / serve_refuses_too_many / answer_within_or_single / maxNode_within_page / page_within_block / page_within_or_lone / page_within_bounded / answer_within / answer_within_block / answer_fits_reply / answer_fits_block_reply / page_prefix / page_held / page_starts / page_empty_iff / page_takes_all / receive_taken_prefix / receive_taken_hashes / receive_taken_progress / receive_taken_nodup / receive_refuses_bad_bytes / receive_refuses_unasked / receive_ne_missing / refused_unanswered / receive_bad_bytes_unanswered / receive_unasked_unanswered / honest_page_taken / fetch_all",
        axis: Lean,
        anchor: "crates/database/p2p/src/message/prolly.rs ProllyNodeRequest, ProllyNodeReply; crates/database/p2p/src/message/signed.rs encode_signed, decode_signed, signing_bytes; crates/database/pinc/src/prolly_pull/mod.rs MAX_NODES_PER_REQUEST, NODE_PAGE_BYTES, MAX_PULL_ITEM_BYTES, MAX_PULL_NODE_BYTES, MAX_PULL_BLOCK_BYTES, REPLY_ENVELOPE_BYTES, MAX_PULL_REPLY, MAX_PULL_BLOCK_REPLY, check_entry, node_cid, node_hash, NodeSource; crates/database/pinc/src/prolly_pull/serve.rs PullHandler::serve, page; crates/database/pinc/src/prolly_pull/pull.rs Pull::fetch, Pull::fetch_blocks, Pull::answer, Pull::refused_node; crates/surfaces/p2p-adapter/src/view_pull/source.rs ViewPullNodes::page; crates/database/pinc/src/error.rs Error::PullUnanswered, Error::PullNodeMissing; crates/foundation/prolly/src/remote_walk.rs RemoteWalk::accept; crates/foundation/prolly/src/remote_walk/check.rs check",
        model_ref: "ProllyPullMessages (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/p2p/src/message/prolly.rs every_message_reads_back_with_its_keys_in_canonical_order, the_signed_bytes_are_the_message_without_its_signature_key, a_message_without_its_signature_key_reads_back_unsigned; crates/database/pinc/src/prolly_pull/mod.rs a_node_cid_reads_back_as_its_hash; crates/database/pinc/src/prolly_pull/serve.rs a_page_is_a_run_from_the_front_within_its_bytes, a_node_at_the_node_cap_goes_and_one_past_it_is_refused, a_block_past_the_page_budget_goes_alone_and_one_past_the_message_limit_is_refused, a_page_stops_before_a_node_the_source_lacks, a_request_for_too_many_nodes_is_refused; crates/database/pinc/src/tests/prolly_pull.rs one_changed_leaf_fetches_one_path, a_badly_signed_node_request_is_never_answered; crates/database/pinc/src/tests/prolly_pull/replies.rs an_empty_page_is_a_node_the_peer_lacks, a_page_of_more_nodes_than_asked_is_refused, a_node_out_of_order_is_refused, a_node_never_asked_for_is_refused, a_node_sent_twice_is_refused, bad_node_bytes_are_refused_like_any_bad_reply, every_full_page_fits_the_reply_limit, a_lone_block_at_the_message_limit_fits_its_reply_limit, a_block_up_to_the_message_limit_is_fetched_alone_and_one_past_it_is_refused",
    },
];
