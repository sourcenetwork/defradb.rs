# `defra.docid_bitmap`: Per-collection DocID bitmap, opted into by directive

- **Parents:** ["defra"]

A collection keeps an internal bitmap whose positions are document short IDs
only when its definition carries the node-local `@docIDBitmap` directive. The
bitmap is off by default: without the directive a collection writes nothing for
it and an unfiltered `COUNT` scans its rows, exactly as before the bitmap
existed, so a collection that does not ask for it pays nothing.

When it is on, the bitmap records every document ever stored in the collection
and every short ID whose document has been deleted. A document is live exactly
when it is present and not deleted, so membership and live-document counts do
not materialize document blobs. Creates mark the ID present; deletes, purges,
truncates, and replicated deletion markers mark it deleted. Both marks are blind
merges, so concurrent creates and deletes to different documents commit without
conflicts.

The flag is node-local: it decides storage this node keeps, so it is not in the
collection's CID and is not replicated. A collection root learned from a synced
definition starts with the bitmap off; a synced successor keeps this node's
existing flag for the root.

Every version of one collection root carries the same flag, and a patch that
sets or clears it on any version sets it on all of them: the bitmap is keyed by
the root's short ID, so versions disagreeing would change what a count means
when another version is activated.

A newly allocated collection root with the directive has an empty bitmap built
in its create transaction. Re-adding a collection whose root is reused, with or
without the directive, removes any old bitmap and leaves the root's bitmap
unbuilt, so a flagged one's count scans until the next open; every version that
survived on the root takes the flag of the collection added again. Enabling an existing collection by patch also scans until
that open. That open rebuilds the bitmap of every flagged root from scratch, from
its document rows and deletion markers, in operands below the store's
value-size limit, never trusting a stored value, and commits it with a built marker.
It deletes the value and marker of every unflagged root. A count reads a bitmap
only when its collection is flagged and its marker exists, so a count between
the patch and the open scans. Clearing the flag deletes the value and marker in
the patch's transaction.

## `defra.docid_bitmap.count`: A no-filter top-level count follows live documents

- **Parents:** ["defra.docid_bitmap"]
- **Scenarios:** ["query::docid_bitmap::count_without_the_directive_scans", "query::docid_bitmap::count_tracks_live_documents", "query::docid_bitmap::count_follows_purge_and_re_add", "query::docid_bitmap::count_in_a_transaction_sees_its_own_creates", "query::docid_bitmap::enabling_at_the_next_open_counts_the_stored_documents", "query::docid_bitmap::disabling_drops_the_bitmap_and_the_count_scans", "db::collection::truncate_under_writers::a_create_during_truncate_is_not_left_in_the_bitmap", "query::docid_bitmap::the_flag_written_on_one_version_holds_for_every_version", "query::docid_bitmap::a_compiled_plan_does_not_shadow_the_bitmap_count", "query::docid_bitmap::the_bitmap_answers_the_same_count_with_compiled_queries_off", "query::docid_bitmap::setting_the_flag_with_a_field_change_persists_it_on_the_old_version", "query::docid_bitmap::a_migration_placeholder_does_not_refuse_a_patch_of_a_flagged_collection", "query::docid_bitmap::deleting_a_collection_drops_its_bitmap", "query::docid_bitmap_lifecycle::whole_version_disable_then_enable_never_reuses_a_stale_bitmap", "query::docid_bitmap_lifecycle::a_collection_added_again_gives_every_version_its_flag", "db::docid::bitmap_lifecycle::replacing_a_version_disables_the_roots_bitmap", "db::docid::bitmap_lifecycle::re_adding_a_collection_restarts_its_root", "net::sync::collection_version::docid_bitmap::a_replicated_delete_lowers_the_count_on_both_nodes"]

`COUNT(Users: {})` returns the number of live documents in `Users`. Adding a
document raises the count by one; deleting, purging, or truncating live
documents lowers it; an update that leaves the document live does not change it;
adding a document after a truncate or a purge raises it again, including one with
the same content as a removed document; a document created while an unfiltered
truncate is sweeping the collection's rows is also removed from the bitmap; and a
count inside an explicit transaction includes that transaction's uncommitted
creates.

The bitmap answers the count only for a collection that carries `@docIDBitmap`
and whose bitmap this open built; otherwise, and whenever a target filter, limit,
order, group, DocID or CID selection, `showDeleted`, view query, document policy,
or application read check requires per-document decisions, the count keeps its
ordinary row-by-row behavior. That holds whether or not the node compiles its
queries: a compiled plan declines the unfiltered count of a flagged collection,
so the count reads the bitmap on a default node as on one with compiled queries
off, and the two answer the same.

Deleting a collection's last version deletes its bitmap value and built marker
in the delete's transaction and gives up its root. A collection added again under
the same name gets a new root, so with the directive it starts from an empty
built bitmap and its count reads that bitmap at once. A delete that leaves
another version of the collection keeps the root, and a collection added again
on it scans until the next open, as described above. A collection with documents
cannot be deleted.

A whole-version replacement that changes `DocIDBitmap` has the same effect as
a leaf patch: the flag propagates to every version of the root, and disabling
it deletes the bitmap and built marker in that same transaction. Re-enabling
after writes while disabled cannot reuse an obsolete built marker.

## `defra.docid_bitmap.sync`: Synced definitions keep the flag node-local

- **Parents:** ["defra.docid_bitmap"]
- **Scenarios:** ["net::sync::collection_version::docid_bitmap::a_synced_patch_keeps_the_local_docid_bitmap", "net::sync::collection_version::docid_bitmap::a_synced_new_root_starts_without_the_docid_bitmap", "db::merge::synced_docid_bitmap::a_flag_cleared_during_a_definition_merge_holds_for_the_synced_version", "db::merge::synced_docid_bitmap::a_replaced_predecessor_cannot_restore_a_stale_flag"]

A synced patch that supersedes a local version of a root carrying
`@docIDBitmap` keeps this node's flag on the successor version. When a local
patch changes the flag while the definition is being merged, the synced version
takes the patched flag, so later patches of the collection are still accepted.
Every synced definition takes the flag of the surviving non-placeholder versions
of its root, including a governed initial definition that joins an existing root. A collection
root learned only from a synced definition starts with `@docIDBitmap` off, even
when the sender had it on.

## `defra.docid_bitmap.patch`: Ordered patches preserve the effective root flag

- **Parents:** ["defra.docid_bitmap"]
- **Scenarios:** ["query::docid_bitmap_patch::moving_the_flag_to_another_member_invalidates_the_bitmap", "query::docid_bitmap_patch::ordered_flag_writes_and_whole_version_restoration_keep_the_final_value", "query::docid_bitmap_patch::copy_and_move_ignore_unused_value_members"]

JSON Patch operations run in order. Repeated writes to the same version use its
final value, including a whole-version replacement restoring the original flag.
Copy and move use the value the patch engine copied, ignoring unused operation
members. Moving `DocIDBitmap` away clears its source root's flag and built marker,
even when the destination is another schema member. Re-enabling after writes
while disabled scans until an open rebuilds the bitmap.

Every affected version of one root must end with the same flag. Only genuinely
different final values on distinct explicitly affected versions are refused,
with `a patch cannot give one collection's versions different @docIDBitmap values. Collection: <name>`.
Otherwise the final flag propagates to every version of that root.
