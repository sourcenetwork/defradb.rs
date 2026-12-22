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

# `defra.prolly.publish`: A tree's nodes commit with the root that names them

- **Parents:** ["defra"]

A node stores prolly tree nodes in regolith, one content-addressed key per node, and each tree's live roots under a key of the tree's own. One publisher per tree writes that tree's roots. Filtered sync (#4044) publishes each page of a query's tree edits this way, from the query's drain.

# `defra.prolly.publish.with_root`: A publication writes the nodes and the root list in one commit

- **Parents:** ["defra.prolly.publish"]
- **Scenarios:** ["storage::stores::prolly_nodes::publish_tests::a_put_is_readable_before_and_after_its_publish", "storage::stores::prolly_nodes::publish_tests::publication_only_stores_nodes_named_by_its_roots", "storage::stores::prolly_nodes::publish_tests::an_edit_stores_nothing_until_the_transaction_that_publishes_its_root", "storage::stores::prolly_nodes::publish_tests::a_missing_root_leaves_the_other_nodes_pending", "storage::stores::prolly_nodes::publish_tests::a_failed_publish_keeps_its_nodes_pending_and_the_next_publish_writes_them", "storage::stores::prolly_nodes::publish_tests::a_publish_dropped_before_its_commit_keeps_its_nodes_pending", "storage::stores::prolly_nodes::publish_tests::reuse::publication_skips_shared_subtrees_after_a_height_change"]

A node put by a tree edit is readable at once and stays in memory, stored nowhere, until a publication commits. A publication replaces its tree's live roots with the roots it is given and, in the same commit, writes the pending nodes those roots reach; the pending nodes they do not reach are dropped. A root that names a node neither pending nor stored fails the publication with `prolly tree node <hash> is missing from the store`. A publication that fails or is dropped before its commit writes nothing and leaves every pending node in place for the next one.

# `defra.prolly.publish.in_txn`: A publication commits or aborts with the caller's transaction

- **Parents:** ["defra.prolly.publish"]
- **Scenarios:** ["storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_staged_in_a_callers_transaction_commits_with_its_writes", "storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_staged_in_an_explicit_transaction_commits_with_it", "datastore::prolly_publication::a_publication_staged_through_the_root_view_commits_with_the_transaction", "storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_in_an_aborted_transaction_writes_nothing", "storage::stores::prolly_nodes::publish_tests::in_txn::a_node_put_after_the_publication_was_taken_stays_pending"]

A caller can stage a publication in a transaction of its own, beside its other writes: a retry attempt, an explicit transaction, or the root view of the datastore transaction the owed-work drain runs. The nodes, the root list and the caller's writes then commit together or not at all: a transaction that aborts, or an attempt that runs again, leaves nothing of the publication stored, and every attempt stages the same writes. The pending nodes stay in memory until the caller records the commit; from then on they are dropped. A node put after the publication was taken is not part of it and stays pending, even when the publication carried the same node.

# `defra.prolly.publish.per_tree`: Each tree publishes its roots on its own

- **Parents:** ["defra.prolly.publish"]
- **Scenarios:** ["storage::stores::prolly_nodes::publish_tests::a_sweep_keeps_every_trees_roots_until_a_tree_is_emptied", "storage::stores::prolly_nodes::publish_tests::in_txn::publications_of_two_trees_commit_side_by_side"]

A publication names its tree and replaces only that tree's roots; the other trees' roots stay as they were. Publications of two different trees never make each other run again, even when they commit at the same time. A publication with no roots removes its tree's roots, and the nodes only that tree reached become eligible for reclaim.

# `defra.prolly.publish.order`: A publication taken earlier never replaces the roots of a later one

- **Parents:** ["defra.prolly.publish"]
- **Scenarios:** ["storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_taken_before_a_committed_one_cannot_put_its_roots_back", "storage::stores::prolly_nodes::publish_tests::in_txn::overlapping_publications_commit_in_the_order_they_were_taken", "storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_of_another_handle_or_a_restart_replaces_the_list", "storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_of_another_tree_is_not_stale", "storage::stores::prolly_nodes::publish_tests::in_txn::a_publication_taken_before_a_removal_cannot_bring_the_roots_back", "storage::stores::prolly_nodes::publish_tests::in_txn::a_stored_order_of_another_length_fails_the_publication"]

Publications of one tree taken from one `ProllyNodes` handle may overlap and commit in any order, but the roots that stay are the ones of the publication taken last: the commit stores the publication's put generation, and the handle that took it, beside the tree's roots, and keeps it when the roots are removed. A publication staged after a later one of the same tree and handle committed fails with `stale publication`, whether it staged in a retry attempt, an explicit transaction or the owed-work drain's root view, and the caller records no commit for it: the call that recorded the newer publication already dropped the nodes the stale one carried, so the pending set stays as that call left it. Stored order bytes that are not exactly 24 long (the handle, then the generation) fail the publication with `the stored publication order is malformed`. A publication of another tree is never stale. A publication of another handle, or of an owner started after a restart, replaces the roots as it commits, since only the store's owner may publish.

# `defra.prolly.reclaim`: Nodes no live root names are deleted in bounded pages

- **Parents:** ["defra"]

A node deletes stored prolly tree nodes that no live root reaches. It works in sweeps over the node keys, one bounded page at a time.

# `defra.prolly.reclaim.keeps_live`: A sweep never deletes a node a live root names

- **Parents:** ["defra.prolly.reclaim"]
- **Scenarios:** ["storage::stores::prolly_nodes::tests::marks::a_root_published_while_a_page_is_swept_keeps_the_old_nodes_it_names", "storage::stores::prolly_nodes::tests::marks::a_root_published_after_the_mark_keeps_the_nodes_it_adds", "storage::stores::prolly_nodes::publish_tests::a_sweep_keeps_every_trees_roots_until_a_tree_is_emptied", "storage::stores::prolly_nodes::publish_tests::an_edit_stores_nothing_until_the_transaction_that_publishes_its_root", "storage::stores::prolly_nodes::publish_tests::reuse::publication_rewrites_a_stored_subtree_outside_the_live_roots", "storage::stores::prolly_nodes::publish_tests::reuse::publication_refuses_a_stored_subtree_with_a_missing_descendant", "storage::stores::prolly_nodes::tests::marks::marks_that_outgrow_their_bound_are_marked_again"]

Every node a live root of any tree reaches stays stored, whenever its root was published: before the sweep began, while it marked, between two of its pages, or while a page was being decided. A page that stages deletes and whose roots change before it commits is decided again against the new roots; a page that deletes nothing commits at its snapshot and deletes nothing. An edit's nodes are never on a page before their root is published, because they are stored only by the commit that publishes it.

# `defra.prolly.reclaim.deletes_unreachable`: A sweep deletes the nodes no root named while it ran

- **Parents:** ["defra.prolly.reclaim"]
- **Scenarios:** ["storage::stores::prolly_nodes::tests::a_reclaim_keeps_only_the_nodes_the_live_roots_name", "storage::stores::prolly_nodes::tests::a_multi_level_tree_reclaims_only_the_nodes_the_live_root_reaches", "storage::stores::prolly_nodes::tests::a_sweep_with_no_live_roots_reclaims_every_node_page_by_page", "storage::stores::prolly_nodes::tests::marks::a_root_published_after_the_mark_keeps_the_nodes_it_adds", "storage::stores::prolly_nodes::publish_tests::pages_reclaim_every_node_the_live_root_left_behind", "storage::stores::prolly_nodes::tests::marks::a_node_a_root_dropped_during_a_sweep_goes_in_the_next_one", "storage::stores::prolly_nodes::publish_tests::schedule::the_scheduler_marks_again_for_each_sweep"]

A stored node that no live root reached when a sweep began, and that no root published while the sweep runs reaches, is deleted once the sweep's pages pass its key. A node already added to the sweep's marks, and that no live root reaches any more, is kept until the sweep marks again: by the next sweep at the latest. A root published and replaced before a sweep snapshot or page read observes it adds nothing to the marks, so a node only that root named may be deleted when the sweep passes its key; roots that remain live stay protected.

# `defra.prolly.reclaim.under_publication`: A sweep keeps its marks and pages commit while its owner keeps publishing

- **Parents:** ["defra.prolly.reclaim"]
- **Scenarios:** ["storage::stores::prolly_nodes::tests::marks::a_root_published_after_the_mark_keeps_the_nodes_it_adds", "storage::stores::prolly_nodes::tests::marks::a_root_published_while_a_page_is_swept_keeps_the_old_nodes_it_names", "storage::stores::prolly_nodes::tests::delete_batches::a_page_whose_nodes_are_all_marked_runs_no_transaction"]

A sweep reads the nodes the live roots reach from one snapshot, outside any transaction, so no publication makes it read them again. Before each page it reads, from a fresh snapshot, the nodes that roots published since add. A page whose every node is marked is done without a transaction: it skips the validated root scan of a delete transaction, so no publication makes it run again. Any other page is decided in one transaction over its unmarked nodes, which reads the live roots and only the nodes a root published after that snapshot adds. Only a publication that commits while that transaction runs, and while the page stages deletes, makes the page run again; each retry walks everything its current roots reach outside the fixed page-start marks, including nodes reached by earlier attempts, because the marks an attempt found merge only after a successful commit. With 64-key pages, sweeps keep finishing at up to about 2,700 publications a second (four writers, each pausing 1 ms between publications); a writer that publishes with no pause at all can keep every page from committing (regolith#327 tracks the delete that removes the limit).

A page's transaction has a bounded retry budget. A stream of publications that conflicts with every attempt makes the page fail; the scheduler keeps the sweep's marks and runs the same page again the next period, so a sweep finishes only while some attempt of each of its pages commits between two publications (tracked in #4065).

# `defra.prolly.reclaim.schedule`: The node reclaims one page per period

- **Parents:** ["defra.prolly.reclaim"]
- **Scenarios:** ["storage::stores::prolly_nodes::publish_tests::the_scheduler_reclaims_old_nodes_and_keeps_the_live_root", "storage::stores::prolly_nodes::tests::a_sweep_walks_one_bounded_page_at_a_time", "storage::stores::prolly_nodes::tests::the_reclaim_period_waits_a_sweeps_budget_between_pages", "storage::stores::prolly_nodes::publish_tests::schedule::a_failed_page_keeps_the_sweeps_marks", "storage::stores::prolly_nodes::publish_tests::schedule::a_dropped_page_keeps_the_sweeps_marks", "storage::stores::prolly_nodes::publish_tests::schedule::a_failed_page_runs_again_from_the_same_place", "storage::stores::prolly_nodes::publish_tests::schedule::the_scheduler_marks_again_for_each_sweep"]

A running node reclaims one page of at most 64 node keys, waiting 468.75 milliseconds after each page before the next (at most 8,192 keys a minute), each page resuming where the last one stopped. A sweep marks once, before its first page, and uses those marks until a page reaches the end of the node keys; the next page starts a new sweep with a new mark. A page or a mark that fails is logged and tried again a period later, from the same place and with the marks the sweep already has; a page dropped before it finishes keeps them too.

# `defra.prolly.reclaim.marks_bound`: A sweep's marks stay within twice what its mark found

- **Parents:** ["defra.prolly.reclaim"]
- **Scenarios:** ["storage::stores::prolly_nodes::tests::marks::marks_that_outgrow_their_bound_are_marked_again"]

A sweep's marks grow by the nodes each root published during the sweep adds when a snapshot or the delete transaction observes it, even after that root is replaced; a root published and replaced before any read adds nothing. Once they hold more than twice the nodes the sweep's mark found, and more than 8,192, the next page marks again from a fresh snapshot before it deletes anything: the new marks hold only what the live roots reach, and the page reports that it marked again. A sweep under a steady stream of publications therefore holds at most about twice its live nodes, plus one page's catch-up.
