use super::{Axis::*, Property, Tier::*};

/// The crates this family's models cover.
pub(super) const CRATES: &str = "prolly, defra-pinc (the pull's stream protocol)";

pub(super) const PROPERTIES: &[Property] = &[
    Property {
        // Lean models chunking under any close rule that reads the item and
        // its open chunk, the byte cap that bounds the open chunk
        // (`open_bounded`), `build` over a sorted list, the one-pass
        // `Builder`, the windowed edit level by level and walked up to the
        // root with the single-child `collapse`, many edits merged and cut in
        // one pass, `diff`'s walk against a
        // per-key comparison, the injective node encoding, and its decoder,
        // which reads a node's bytes back and refuses bytes after them. SHA-256 is
        // trusted collision-free; an edit's window is any run of chunks that
        // holds the change, where Rust finds it by key.
        family: "Prolly tree catch-up",
        name: "chunks_append / closes_append / chunks_flatten / chunks_nonempty / chunks_shrink / open_bounded / build / sorted_insert / sorted_erase / eq_of_same_entries / build_same_entries / insert_comm / erase_insert_comm / insert_insert / canon_chunks / rewrite_level_refines / rewrite_level_up / walk_levels / edit_root / merge_eq_changes / cuts_refine / batch_levels / batch_root / builder_root / diff_eq / mergeDiff_spec / encode_injective / decode_encode / decode_refuses_trailing",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/chunk.rs Chunker::push, Chunker::finish, chunk; crates/foundation/prolly/src/hash.rs is_boundary; crates/foundation/prolly/src/tree.rs Tree::build, raise, collapse; crates/foundation/prolly/src/build.rs Builder::push, Builder::finish, Builder::feed, Builder::close; crates/foundation/prolly/src/edit.rs Tree::edit, rewrite_level, splice; crates/foundation/prolly/src/batch.rs Tree::apply, rewrite_window, Merge::chunk, Merge::rest; crates/foundation/prolly/src/diff.rs diff, Walk::open, Walk::take; crates/foundation/prolly/src/node.rs Node::encode, Node::decode, Item::encoded_len, MAX_CHUNK_BYTES",
        model_ref: "ProllyTree (lake build)",
        tiers: &[Boundary],
        bound_by: "",
    },
    Property {
        // Lean models the walk's queue of peer pieces merged with the local
        // cursor, one constructor per branch of `RemoteWalk::advance`. It
        // trusts that a subtree marked held is a nonempty run of local
        // entries (`Local::first_key_of` reaches it from the live root) and
        // that a peer hash names one subtree. Pages and the frontier change
        // when the walk stops, not a step, so they are not modelled; that the
        // walk ends is left to the Rust tests.
        family: "Prolly tree catch-up",
        name: "walk_eq_diff / run_eq / held_front / seek_past / turned_open / sortedFlatten: a remote walk run to its end reports exactly diff's differences, local entries in the gap before a skipped subtree included, and the node checks make a peer level sorted",
        axis: Lean,
        anchor: "crates/foundation/prolly/src/remote_walk.rs RemoteWalk::new, RemoteWalk::advance, RemoteWalk::open_arrived, RemoteWalk::open_at, RemoteWalk::children, RemoteWalk::accept, held_children; crates/foundation/prolly/src/remote_walk/local.rs Local::seek_after, Local::first_key_of; crates/foundation/prolly/src/remote_walk/check.rs check",
        model_ref: "ProllyRemoteWalk (lake build)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/prolly/tests/integration/remote_walk.rs the_walk_reports_what_diff_reports, a_local_entry_before_a_held_subtree_is_reported, a_dropped_advance_loses_nothing, a_peer_node_out_of_place_is_refused",
    },
    Property {
        // The request, arrival, opening, cancellation and paging protocol
        // around the walk's merge. The frontier counts every peer node held
        // but the open path to the next piece, so a walk of frontier one
        // still descends; one place stays free for the next piece's own node,
        // so a sibling never takes it; an arrived batch's opens are charged
        // against the same slice as the merge, so a batch bigger than a call
        // resumes; and a dropped call keeps what it already reported while
        // the queue is past it. Which entries differ, and the checks a peer
        // node must pass, are the Lean proofs above; a page ends a call with
        // nothing lost, as the slice does, so only the slice is modeled.
        family: "Prolly tree catch-up",
        name: "HeldBounded / Progress / Budget / NoLoss: the walk holds at most its frontier of peer nodes beyond the open path to the next piece, always leaves the next piece's own node askable, charges opening an arrived batch against the slice, and a dropped call loses no difference",
        axis: Tla,
        anchor: "crates/foundation/prolly/src/remote_walk.rs RemoteWalk::new, RemoteWalk::wants, RemoteWalk::accept, RemoteWalk::open_arrived, RemoteWalk::open_at, RemoteWalk::advance, RemoteWalk::occupancy; crates/foundation/prolly/src/remote_walk/local.rs Local::seek_after, Local::first_key_of",
        model_ref: "MC_ProllyRemoteWalk_{Green,Green_SliceThree}.cfg (GREEN) / MC_ProllyRemoteWalk_Red_{PathCounted,NoReserve,Unbudgeted,DroppedReport}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/foundation/prolly/tests/integration/remote_walk.rs the_frontier_caps_what_is_asked_for_and_held, an_open_sibling_never_takes_the_place_the_descent_needs, a_batch_of_arrived_nodes_opens_within_one_call, a_dropped_advance_loses_nothing",
    },
    Property {
        // The pull runs over pinc (`defra-pinc`'s `prolly_pull`); what the
        // puller fetches for a differing entry is its caller's, so FetchChanged
        // and InvalidateOnMerge are the contract of view sync, the first
        // caller (#3647 stage 3). Each pull is one atomic step and read access never changes, so
        // "caught up" means caught up with the responder as it was at that
        // step, and a read revoked mid-pull is not checked. PulledHolds is
        // about pulls whose walk completes: `ProllyTree.diff_eq` and
        // `ProllyTree.mergeDiff_spec` show a completed walk reports exactly the
        // differing keys, but not that the walk ends or that every node read
        // succeeds. A walk that fails makes no "caught up" claim and changes
        // nothing, a stutter step the model already allows.
        family: "Prolly tree catch-up",
        name: "NoLeak / PulledHolds: a pull never shows a peer a document it may not read, and a pull that ends caught up leaves the puller holding every version the responder could show it at that pull",
        axis: Tla,
        anchor: "crates/foundation/prolly/src/tree.rs Tree::build, Tree::root; crates/foundation/prolly/src/diff.rs diff; crates/database/pinc/src/prolly_pull/serve.rs PullHandler::serve, page; crates/database/pinc/src/prolly_pull/pull.rs Pull::open, Pull::walk, PullWalk::next, Pull::fetch",
        model_ref: "MC_ProllySync_Green.cfg (GREEN) / MC_ProllySync_{Red_NoFilter,Red_StaleRoot,Red_MissingOnly,Red_KeepClaim}.cfg (RED)",
        tiers: &[Boundary],
        bound_by: "crates/database/pinc/src/tests/prolly_pull.rs equal_roots_end_the_pull_at_once, one_changed_leaf_fetches_one_path, a_root_request_for_a_tree_not_served_offers_none_and_cannot_be_walked",
    },
];
