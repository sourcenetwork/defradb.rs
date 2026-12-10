# `defra.prolly.remote_diff`: A prolly tree is diffed against a peer's tree without storing it

- **Parents:** ["defra"]

A node finds where its own prolly tree and a peer's tree differ by asking the peer for the peer tree's nodes, as `RemoteWalk` in the `prolly` crate does. The node stores none of the peer's nodes. Filtered sync (#4044) runs this walk once its p2p service is wired in; until then the walk's tests live in the `prolly` crate, since no client can reach it.

# `defra.prolly.remote_diff.differences`: The walk reports exactly the keys whose values differ

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::the_walk_reports_what_diff_reports", "prolly::remote_walk::the_walk_matches_diff_after_a_few_edits_on_each_side", "prolly::remote_walk::equal_roots_ask_for_nothing", "prolly::remote_walk::a_chunk_closed_by_one_huge_item_is_accepted"]

A walk run to its end reports every key whose value differs between the local tree and the peer's tree, and no other key, in ascending key order. Each difference carries the key, the local value (none when only the peer has the key) and the peer's value (none when only the local tree has it). The report is the one `prolly::diff` gives for the same two trees. Two trees with the same root report nothing.

# `defra.prolly.remote_diff.gap`: Local entries before a skipped subtree are reported

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::a_local_entry_before_a_held_subtree_is_reported"]

A peer subtree the local tree already holds is skipped without being asked for. The local entries that come after the key before that subtree in the peer's node, and before the subtree's first key, are reported as local only. The peer does not have them, even though the subtree itself matches.

# `defra.prolly.remote_diff.rounds`: Each round trip asks for the next level of every differing subtree

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::equal_roots_ask_for_nothing", "prolly::remote_walk::one_changed_entry_reads_one_path_and_asks_one_level_per_round", "prolly::remote_walk::a_local_entry_before_a_held_subtree_is_reported"]

Once every node it asked for has arrived, the walk asks for the children of all of them in its next request, a batch at a time bounded by its slice of work (see `defra.prolly.remote_diff.pages`). With a frontier wide enough, and once the arrived batch has opened, the walk takes one round trip per level of the peer's tree. A batch bigger than the slice opens over several calls, and a caller that asks for the children already queued between those calls adds a request for that level: the one-round-per-level count assumes the batch finishes opening before the next request. A peer subtree the local tree holds, reachable from the local root at the same level with the same last key, is never asked for. Equal roots ask for nothing.

An edit that keeps every chunk boundary asks for one node per level, so its round trips and its nodes are the same count. An edit that moves a boundary splits or merges chunks, and the new chunks beside the changed one are not held locally: they are asked for in the same round as the changed path. The round trips stay one per level; the nodes asked for in a round is the number of differing subtrees, not always one.

# `defra.prolly.remote_diff.frontier`: The walk holds at most its frontier of peer nodes

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::the_frontier_caps_what_is_asked_for_and_held", "prolly::remote_walk::an_open_sibling_never_takes_the_place_the_descent_needs", "prolly::remote_walk::a_frontier_of_one_still_walks"]

The walk counts every peer node it holds beyond the open path to the next piece: asked for and not yet arrived, arrived and not yet opened, or opened with children still waiting. The open path itself is the descent, so it is not counted, and it never grows past the peer tree's depth. The walk asks for no more nodes than the frontier leaves room for, keeping one place free for the read the next piece needs, so a sibling never takes it. The next piece's own node is still asked for when that reserved place is all there is, because otherwise the walk would stop. A walk with a frontier of 1 still finishes: it descends level by level, holding at most one node beyond the open path.

# `defra.prolly.remote_diff.pages`: Differences come out in pages and long runs yield, and opening a batch is budgeted

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::the_walk_reports_what_diff_reports", "prolly::remote_walk::advance_yields_on_a_long_run_of_equal_entries"
  "prolly::remote_walk::a_batch_of_arrived_nodes_opens_within_one_call", "prolly::remote_walk::one_call_does_at_most_a_slice_of_work"]

One call to `advance` adds at most a page of differences, then returns `Page`. A call also returns `Page` after going through 4096 pieces, even when none of them differs, so a long run of equal entries never holds the thread. Opening the arrived batch is charged against that same slice: the children of a batch queue a piece at a time, and a batch bigger than the slice finishes over the next calls, from where it stopped, so one call never queues a whole batch. It returns `Nodes` when the next difference needs a peer node not yet in hand, and `Done` once every difference is out.

# `defra.prolly.remote_diff.resume`: A dropped call loses nothing

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::a_dropped_advance_loses_nothing", "prolly::remote_walk::the_walk_reports_what_diff_reports"]

An `advance` dropped before it returns, for example while it waits on a local read, leaves the walk where it was. The next call carries on, and the walk still reports exactly the differences. A caller may answer only some of the nodes asked for before calling again, and may ask for more nodes after a full page.

The differences a call appended to `out` are the caller's to keep: the walk consumed the peer entries behind them, so the next call never reports those again. A caller must drain `out` before calling again, keeping its contents and clearing the vector, and must keep whatever a dropped call already put there. A caller that clears `out` after a dropped call, or discards it, loses those differences from its own report.

# `defra.prolly.remote_diff.node_checks`: A peer node that does not fit its place is refused

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::a_peer_node_out_of_place_is_refused", "prolly::remote_walk::a_peer_subtree_matching_the_local_root_must_fit_its_place", "prolly::remote_walk::a_held_peer_subtree_must_start_above_the_key_before_it", "prolly::remote_walk::a_child_named_by_two_peer_nodes_is_refused"]

The walk checks each peer node against the place its parent gives it before it reads the node. A node that fails stops the walk with `prolly tree node <hash> from a peer <fault>`, where the fault is one of:

- the bytes hash to another hash: `bytes hash to <hash>`;
- the bytes are not one node's encoding: `not a node encoding`;
- the node is empty: `holds no item`;
- the node is at another level than its parent places it: `is at level <found>, its parent places it at <expected>`;
- a root is above level 64: `root is at level <level>, past 64`;
- its keys repeat or go down: `keys are not strictly ascending`;
- its first key is not above the key before it in its parent: `first key is not above the lower bound`;
- its last key is not the key its parent holds for it: `last key differs from its parent's item`;
- an internal item is not a 32-byte hash: `internal item holds <n> bytes, not a 32-byte hash`;
- the items before its last take 64 KiB or more and number more than one: `items before the last take <n> bytes, past the chunk cap`;
- an internal root has a single child: `internal root holds a single child`;
- it names a child that is already queued: `names a child already queued`.

The same rules hold for a peer subtree the local tree holds. It counts as held only when the local tree has it at the level and with the last key the peer's parent gives it. If it starts at or below the key before it, the walk is refused with `first key is not above the lower bound`. A chunk that one item of 64 KiB or more filled before its last item was added is accepted, because the tree builds such chunks.

# `defra.prolly.remote_diff.unasked`: A node the walk did not ask for is refused

- **Parents:** ["defra.prolly.remote_diff"]
- **Scenarios:** ["prolly::remote_walk::a_node_not_asked_for_is_refused"]

Bytes handed to the walk for a hash it has not asked for, or for a hash already answered, are refused with `prolly tree node <hash> was not asked for`, and the walk keeps nothing of them.
