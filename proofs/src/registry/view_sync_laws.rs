use super::{Axis::*, Property, Tier::*};

pub(super) const CRATES: &str = "prolly, storage, p2p, p2p-adapter, schema, db, defra-core, views (#3647)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "unread_edit_same_leaf / skip_iff / distinct_heads_distinct_leaf / same_leaf_same_values / red_value_leaf_hides_writes / memberRoot_same_set / memberRoot_perm / root_same_heads",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/tree.rs Tree; crates/foundation/prolly/src/build.rs Builder; crates/foundation/defra-core/src/view_block/leaf.rs ReadHeads::leaf_hash; crates/database/views/src/single/member.rs MemberTree::build",
        model_ref: "ViewMemberLeaf (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "treeKey_inj / item_ne_empty / treeKey_order / empty_sorts_last / entries_keys_nodup / entry_count / same_positions_same_root",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/tree.rs Tree; crates/foundation/prolly/src/node.rs Node::encode; crates/foundation/prolly/src/diff.rs diff; crates/database/views/src/tree/tree_key.rs tree_key; crates/database/views/src/tree/edits.rs TreeEdits::apply; crates/database/views/src/tree/from_positions.rs build_in_memory, compared_tree; crates/database/views/src/single/winner.rs serve_winner",
        model_ref: "ViewTreeEntry (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "keys_canonical / ViewPush.toWire_canonical / decode_encode_push / encode_inj_reply / PullAnswer.ofWire_toWire / GroupReply.ofWire_toWire / encode_inj_leaf_request / encode_inj_leaf_reply / mkPush_inline_all / mkPush_few / page_few / page_split / page_bound / page_within_or_lone / page_within_cap / reply_fits / fetch_all / preimage_omits_signature / preimage_ne_empty_signature / heard_binds_sender / forged_sender_not_heard / red_unbound_key_hears_forgery",
        axis: Lean,
        anchor: "crates/database/p2p/src/message/view.rs ViewRef, ViewPullAnswer; crates/database/p2p/src/message/view_push.rs ViewPush, ViewPush::of_version, VIEW_PUSH_INLINE_BUDGET, MAX_VIEW_ITEMS; crates/database/p2p/src/message/bounded.rs at_most; crates/database/p2p/src/message/view_group.rs ViewGroupRequest, ViewGroupReply; crates/database/views/src/sync/group_page.rs group_page; crates/surfaces/p2p-adapter/src/view_push/group.rs MAX_VIEW_GROUP_ITEM, MAX_VIEW_GROUP_REPLY, fetch_page; crates/database/p2p/src/message/pushlog.rs PushLogRequest; crates/database/p2p/src/message/docsync.rs DocSyncRequest, DocSyncReply; crates/database/p2p/src/message/signed.rs SignedMessage, encode_signed, signing_bytes; crates/database/pinc/src/message_signer.rs MessageSigner::sign, verify_signed",
        model_ref: "ViewSyncMessages (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/message_signer.rs a_missing_empty_or_altered_signature_is_refused, a_message_signed_by_another_peer_is_refused; crates/database/pinc/src/tests/prolly_pull.rs an_unsigned_or_badly_signed_root_request_is_never_answered, a_badly_signed_node_request_is_never_answered, an_unsigned_or_badly_signed_answer_is_taken_as_no_answer; tools/integration-test/tests/testo/view/sync/push_admission.rs a_pushed_item_of_five_mib_is_fetched_alone_and_served",
    },
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "readMarker_markerKey / marker_no_prefix / peer_scan_exact / view_scan_exact / view_family_apart",
        axis: Lean,
        anchor: "crates/engine/storage/src/keys/peerstore.rs ReplicatorRetryDocIDKey, ReplicatorRetryDocIDKey::peer_prefix; crates/engine/storage/src/stores/peerstore/scope_batch.rs ScopeRecord; crates/surfaces/p2p-adapter/src/retry.rs spawn_retry_loop",
        model_ref: "ViewRetryMarker (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "eligible_iff / eligible_mono / refusal_local / refusal_first_by_name / refusal_order_free / refusal_policy_first / scope_refusal / view_source_refusal / dagless_source_refusal / activation_not_single_ineligible / delivered_eligible_both / receive_take_needs_all / receive_maintained_never_taken / receive_maintained_iff / admitsInto_view_only / receive_during_role_change / receive_invalid_last / receive_precedence / syncDocuments_docIDs_first / syncDocuments_reason_before_maintained / syncDocuments_maintained_iff",
        axis: Lean,
        anchor: "crates/foundation/schema/src/definition_validation/global_validators.rs validate_materialized_has_no_policy; crates/database/p2p/src/sync/receive_gate.rs ArrivalRefusal; crates/database/views/src/eligibility/mod.rs view_sync_eligibility, definition_refusal; crates/database/views/src/grouping/mod.rs ungrouped_source; crates/database/db/src/view/output.rs DB::build_output; crates/database/views/src/sync/arrival.rs Arrival::verdict; crates/database/views/src/sync/maintained.rs maintained_here, taking_generations; crates/surfaces/p2p-adapter/src/view_push/receiver.rs refusal_of",
        model_ref: "ViewEligibilityRule (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/database/views/tests/maintained.rs every_arrival_gets_the_first_refusal_in_order, a_view_maintained_here_never_takes_another_nodes_version",
    },
    Property {
        family: "View sync laws (#3647 stage 2)",
        name: "members_same_docs / skip_migration_free / member_reads_plain / output_key_free / materialized_key_free / local_reads_all / marked_iff / mark_stays / mark_any_order",
        axis: Lean,
        anchor: "crates/foundation/defra-core/src/block.rs Block::is_encrypted; crates/database/db/src/block/heads/document.rs mark_encrypted, is_marked_encrypted; crates/database/db/src/merge/merge_handler/composite_heads.rs update_heads; crates/database/db/src/view/member_heads.rs StoreHeads::read; crates/database/views/src/single/sources.rs source_groups; crates/database/db/src/view/output.rs DB::build_output",
        model_ref: "ViewEncryptedSkip (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
];
