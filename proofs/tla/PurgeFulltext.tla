---- MODULE PurgeFulltext ----
\* A user purges one of two indexed documents, possibly after deleting it.
\* Search must keep the other document's posting and the right totals, even
\* if the user purges the same DocID again. The target has two tokens and
\* the survivor one, so document counts and token counts are different.
\* Models Collection::delete_with_indexes_checked in crates/database/db/src/collection/index.rs,
\* DB::purge_rows in crates/database/db/src/collection/ops/purge.rs and
\* FullTextIndex::delete in crates/engine/storage/src/index/fulltext.rs.
EXTENDS Integers  \* The deltas to the statistics are signed.
CONSTANT Mode  \* Select the live-only rule or one planted mistake.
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

Delete ==  \* Logical deletion retains the value but removes it from search.
  /\ row = "live"  \* Only a live document can be deleted.
  /\ row' = "deleted"  \* The marker and the value now coexist.
  /\ Remove  \* The text no longer counts.
  /\ UNCHANGED purges  \* No purge occurred.

Purge ==  \* A purge may happen directly, after delete or a second time.
  /\ purges < 2  \* Explore one repeat.
  /\ purges' = purges + 1  \* Record that this call finished.
  /\ row' = IF Mode = "keep" /\ row = "deleted" THEN row ELSE "absent"  \* Physical cleanup is unconditional.
  /\ IF (row = "live" /\ Mode # "skip") \/ (row = "deleted" /\ Mode = "repeat")  \* Only a live lookup should return text.
        THEN Remove  \* Remove postings and both contributions together.
        ELSE UNCHANGED <<postings, docs, tokens>>  \* No live text, no index work.

Spec == Init /\ [][Delete \/ Purge]_vars  \* Each action is a committed transaction.

\* The statistics must count exactly the text of the live documents.
CorpusExact == <<docs, tokens>> = IF row = "live" THEN <<2, 3>> ELSE <<1, 1>>  \* Always include the survivor.
\* Only live documents may appear in search.
PostingsExact == postings = IF row = "live" THEN {"target", "survivor"} ELSE {"survivor"}  \* No stale posting.
\* Even a logically deleted row must lose its value when purged.
Purged == purges > 0 => row = "absent"  \* Showing deleted rows cannot bring it back.
====
