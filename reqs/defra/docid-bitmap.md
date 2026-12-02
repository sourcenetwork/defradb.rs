# `defra.docid_bitmap`: Per-collection DocID bitmap

- **Parents:** ["defra"]

Each collection keeps an internal bitmap whose positions are document short IDs. The bitmap records every document ever stored in the collection and every short ID whose document has been deleted. A document is live exactly when it is present and not deleted, so membership and live-document counts do not materialize document blobs. Creates mark the ID present; deletes, purges, truncates, and replicated deletion markers mark it deleted. Both marks are blind merges, so concurrent creates and deletes to different documents commit without conflicts. A first open after this index is introduced backfills active collections from their stored document rows and deletion markers.

## `defra.docid_bitmap.count`: A no-filter top-level count follows live documents

- **Parents:** ["defra.docid_bitmap"]
- **Scenarios:** ["query::docid_bitmap::count_tracks_live_documents", "query::docid_bitmap::count_follows_purge_and_re_add", "query::docid_bitmap::count_in_a_transaction_sees_its_own_creates"]

`COUNT(Users: {})` returns the number of live documents in `Users`. Adding a document raises the count by one; deleting, purging, or truncating live documents lowers it; an update that leaves the document live does not change it; adding a document after a truncate or a purge raises it again, including one with the same content as a removed document; and a count inside an explicit transaction includes that transaction's uncommitted creates. The bitmap answers the count only when no target filter, limit, order, group, DocID or CID selection, `showDeleted`, view query, document policy, or application read check requires per-document decisions; otherwise the count keeps its ordinary row-by-row behavior.
