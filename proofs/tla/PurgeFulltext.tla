---- MODULE PurgeFulltext ----
\* A user purges one of two indexed documents, possibly after deleting it
\* or after truncate hid it and failed before removing any index entries.
\* Search must keep the other document's posting and the right totals, even
\* if the user purges the same DocID again. The target has two tokens and
\* the survivor one, so document counts and token counts are different.
\* Rust: crates/database/db/src/collection/index.rs delete_with_indexes_checked, set_deletion_marker, legacy_cleanup_pending, indexed_document.
\* Rust: crates/database/db/src/merge/merge_handler/composite_persist.rs handle_deletion.
\* Rust: crates/database/db/src/collection/ops/purge.rs purge_rows.
\* Rust: crates/engine/storage/src/index/fulltext.rs FullTextIndex::delete.
EXTENDS Integers  \* The deltas to the statistics are signed.
CONSTANT Mode  \* Select the outstanding-contribution rule or one planted mistake.
VARIABLES row, postings, docs, tokens, purges  \* Storage, searchable IDs, totals and completed purges.
vars == <<row, postings, docs, tokens, purges>>  \* The complete state of our example.

Init ==  \* Both documents start live and indexed.
  /\ row = "live"  \* The target still has a value without a deletion marker.
  /\ postings = {"target", "survivor"}  \* Both can be found.
  /\ docs = 2  \* Both have nonempty text.
  /\ tokens = 3  \* Their two lengths add together.
  /\ purges = 0  \* Neither has been purged.

Remove ==  \* Apply the target's index deletion, as one part of the transaction.
  /\ postings' = postings \ {"target"}  \* Deleting absent posting keys is harmless.
  /\ docs' = docs - 1  \* The count delta applies even if those keys were absent.
  /\ tokens' = tokens - 2  \* The retained text determines the length delta.

Legacy ==  \* Upgrade a retained row from the old, shared marker format.
  /\ row \in {"deleted", "marked"}  \* Only the former published a tombstone.
  /\ row' = IF row = "deleted" THEN "oldDelete" ELSE "oldTruncate"
  /\ UNCHANGED <<postings, docs, tokens, purges>>  \* No index changes on open.

Delete ==  \* Logical deletion retains the value but removes it from search.
  /\ row \in {"live", "marked", "oldTruncate"}  \* A peer may replace a hidden value.
  /\ row' = "deleted"  \* No further index work is due for this value.
  /\ IF row = "marked" /\ Mode = "forget"  \* A broken merge loses the prior text.
        THEN UNCHANGED <<postings, docs, tokens>>  \* It leaves the old entries.
        ELSE Remove  \* Remove them before replacing the value or the marker.
  /\ UNCHANGED purges  \* No purge occurred.

Mark ==  \* A truncate attempt commits its markers but fails to clean up.
  /\ row # "absent"  \* The target still has a value.
  /\ row' = IF row = "live" \/ Mode = "overwrite" THEN "marked" ELSE row  \* Preserve existing markers.
  /\ UNCHANGED <<postings, docs, tokens, purges>>  \* The index sweep never ran.

Owed ==  \* Should purge remove an index contribution?
  \/ row = "live" /\ Mode # "skip"  \* Direct purge.
  \/ row = "marked" /\ Mode # "hidden"  \* A full truncate still owes cleanup.
  \/ row = "deleted" /\ Mode = "repeat"  \* Planted bug: subtract twice.
  \/ row = "oldTruncate" /\ Mode # "legacySkip"  \* The old marker has no tombstone.
  \/ row = "oldDelete" /\ Mode = "legacyRepeat"  \* Bug: ignore the delete head.

Purge ==  \* A purge may happen directly, after delete or a second time.
  /\ purges < 2  \* Explore one repeat.
  /\ purges' = purges + 1  \* Record that this call finished.
  /\ row' = IF Mode = "keep" /\ row = "deleted" THEN row ELSE "absent"  \* Physical cleanup is unconditional.
  /\ IF Owed  \* The marker tells us whether cleanup ran.
        THEN Remove  \* Remove postings and both contributions together.
        ELSE UNCHANGED <<postings, docs, tokens>>  \* Nothing left to subtract.

Spec == Init /\ [][Delete \/ Mark \/ Legacy \/ Purge]_vars  \* Include old stores.

Counted == row \in {"live", "marked", "oldTruncate"}  \* Hidden rows may still count.
\* The statistics must count exactly the text that still has index entries.
CorpusExact == <<docs, tokens>> = IF Counted THEN <<2, 3>> ELSE <<1, 1>>  \* Always include the survivor.
\* Purge removes the posting even if a truncate had already hidden the document.
PostingsExact == postings = IF Counted THEN {"target", "survivor"} ELSE {"survivor"}  \* No stale posting.
\* Even a logically deleted row must lose its value when purged.
Purged == purges > 0 => row = "absent"  \* Showing deleted rows cannot bring it back.
====
