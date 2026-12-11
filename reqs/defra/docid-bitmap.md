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
collection's CID and is not replicated. A synced definition arrives with the
bitmap off.

Every version of one collection root carries the same flag, and a patch that
sets or clears it on any version sets it on all of them: the bitmap is keyed by
the root's short ID, so versions disagreeing would change what a count means
when another version is activated.

A patch takes effect at the next open, which is the only time the bitmap is
rebuilt. That open rebuilds the bitmap of every flagged root from scratch, from
its document rows and deletion markers, in operands below the store's
value-size limit, never trusting a stored value; then it writes a built marker.
It deletes the value and marker of every unflagged root. A count reads a bitmap
only when its collection is flagged and its marker exists, so a count between
the patch and the open scans. Clearing the flag deletes the value and marker in
the patch's transaction.

## `defra.docid_bitmap.count`: A no-filter top-level count follows live documents

- **Parents:** ["defra.docid_bitmap"]
- **Scenarios:** ["query::docid_bitmap::count_without_the_directive_scans", "query::docid_bitmap::count_tracks_live_documents", "query::docid_bitmap::count_follows_purge_and_re_add", "query::docid_bitmap::count_in_a_transaction_sees_its_own_creates", "query::docid_bitmap::enabling_at_the_next_open_counts_the_stored_documents", "query::docid_bitmap::disabling_drops_the_bitmap_and_the_count_scans", "db::collection::truncate_under_writers::a_create_during_truncate_is_not_left_in_the_bitmap", "query::docid_bitmap::the_flag_written_on_one_version_holds_for_every_version"]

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
ordinary row-by-row behavior.
