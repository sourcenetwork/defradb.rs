---- MODULE BackupRestoreBatch ----
\* The story, in plain words.
\*
\* A restore reads a backup's documents in file order. Committing each
\* document on its own costs a disk sync for every step (its keys and
\* blocks, its merge, its merged marks), and the syncs, not the work, are
\* what a restore spends its time on. So it batches: the documents whose
\* records end are held as pending, a few at a time, and then merged
\* together. Merging a batch
\*   1. stores what the batch holds in one transaction: its keys, and its
\*      blocks unmerged and pending (their to-merge marks name the import);
\*   2. merges every head of the batch, each through the merge handler with
\*      its own checks (whose document it resolves to, `backup-import` again,
\*      no document access control: BackupRestoreAdmin); the model lets the
\*      merges end in any order, and the code's
\*      file order, several heads to a transaction, is one of them. The code
\*      merges up to MERGES heads of created single-head documents in one
\*      transaction, and when that transaction fails it merges them again
\*      one by one in their own; Merge(h) is each head's merge whichever way
\*      it lands. A head-level rollback, where the shared transaction undoes
\*      the heads before the one that refused and the per-head retry applies
\*      them again, applies each head at most once either way, so the model
\*      need not say which; it says only that a refused head is never
\*      applied and that the run's error is the first refused document's;
\*   3. once every merge of the batch has ended, marks merged what each head
\*      that merged applied (its blocks' merged marks, their pending marks
\*      cleared), in a write of its own.
\* A batch merges once it holds Cap documents, and at the end of the file.
\* Its blocks are stored before that whenever those held fill a store write
\* (WriteCap documents' worth here; PUT_BYTES of blocks in the code).
\*
\* A head the file holds only after its document's record ended - a chunk's
\* delete, written after every document - depends on the documents before it
\* (the chunk's parent's delete). When it arrives, the batch pending merges
\* first, and then it merges alone.
\*
\* A document whose record names a head the file does not hold yet has that
\* head awaited: it is not merged, while the documents after it are still
\* queued and merged. Whether it is missing is known only at the trailer,
\* because a valid late head can arrive before then; at the trailer an
\* awaited head that never arrived is weighed against that batch's merge
\* failures by the document's place in the file.
\*
\* Who acts: one restorer; a crash that stops it between any two of its steps,
\* at most MaxCrashes times; then a new run of the same import starts the file
\* again. What committed survives a crash: stored blocks, merges (with each
\* head's APPLIED key) and written merged marks. What the run held does not:
\* its place in the file, the pending batch, the blocks not yet stored, the
\* merged marks not yet written.
\*
\* A new run merges every head again: the APPLIED key makes the merge of a
\* head merged before apply nothing (BackupRestoreResume models that guard),
\* and it marks merged what a crash left unmarked.
\*
\* What must never happen:
\*   1. a merged mark durable before the merge it covers - INV_MarkAfterData.
\*      A peer passes over a block marked merged, so a run stopped there
\*      would leave the head's data applied by nobody;
\*   2. a head applied twice - INV_ExactlyOnce;
\*   3. a run that finished without every head merged and marked -
\*      INV_Complete;
\*   4. a late head merged before a document the file holds before it -
\*      INV_LateAfterBefore;
\*   5. an import that fails with anything but the error of the first failed
\*      document in file order: not a batch's error, not whichever merge ended
\*      first, not a later document whose head lookup failed over an earlier
\*      document whose merge failed, and not a later refusal or lookup failure
\*      over an earlier document whose ordinary head was awaited and never
\*      arrived by the trailer - INV_OwnError;
\*   6. a refused head merged - INV_RefusedNeverMerged: each head of a batch
\*      meets its own checks;
\*   7. more than Cap documents pending - INV_Bounded.
\*
\* The guards, each with a RED configuration that removes it:
\*   - MarkAfterMerge: a merged mark waits for the head's merge to commit.
\*     Red_MarkBeforeMerge writes the batch's merged marks with its blocks
\*     (INV_MarkAfterData).
\*   - SettleBeforeLate: a late head merges the pending batch first.
\*     Red_LateUnsettled merges it at once (INV_LateAfterBefore).
\*   - OwnError: the import fails with the first failed document of the batch
\*     in file order, a document whose head lookup failed included, and at the
\*     end of the file an awaited head that never arrived:
\*     Red_BatchError fails with whichever refusal it met first in time;
\*     Red_MissingHead lets a later document's missing head answer over an
\*     earlier document's refusal; Red_AwaitedHead lets a later document's
\*     refusal answer over an earlier awaited head at the trailer
\*     (INV_OwnError).
\*   - PerHeadCheck: every head meets its own checks. Red_SharedCheck checks a
\*     batch's first head and lets the others through (INV_RefusedNeverMerged).
\*   - Capped: a batch merges at Cap documents, and its blocks are stored at
\*     WriteCap. Red_Uncapped merges and stores only at the end of the file
\*     (INV_Bounded).
\*   - DeferRetried: a head a shared transaction deferred is merged again
\*     alone before its batch finishes. Red_DeferDropped drops it
\*     (INV_DeferredMerged). The code's validator reads through a snapshot of
\*     its own, so it cannot see a document merged in the same transaction:
\*     without the retry the import fails on a verdict that only needed the
\*     commits visible (restore/batch.rs's deferred heads, merged by
\*     Restore::merge_deferred once the runs before them are done).
\*
\* Correspondence to code (crates/database/db/src/backup/car_import/restore.rs
\* and restore/batch.rs):
\*   - Read (a document)   <-> Restore::record ends the span: Restore::end_span,
\*                             which merges the batch at BATCH_DOCUMENTS
\*   - StoreWrite          <-> Restore::flush_when_full's Restore::flush
\*   - Flush               <-> Restore::flush, first in Restore::merge_pending
\*   - Assemble            <-> Restore::merge_pending's loop calling
\*                             Restore::heads: each pending document's head
\*                             lookup runs in file order, and a document
\*                             whose genesis lookup fails stops the loop at
\*                             itself, keeping the documents before it. A
\*                             document whose ordinary head is awaited stays
\*                             out of the merges, while later documents are
\*                             queued and merged
\*   - Merge(h)            <-> Restore::merge_run: up to MERGES heads of
\*                             single-head documents this backup creates in
\*                             one transaction (DbMergeHandler::
\*                             try_restore_batch, process_block_in_txn per
\*                             head, in file order), and Restore::merge_head
\*                             head by head for the rest and for a run whose
\*                             transaction failed
\*   - Finish              <-> Restore::merge_pending's first failure in
\*                             file order, a head lookup failure included,
\*                             after the heads that merged are walked; at
\*                             the trailer it also weighs the awaited heads
\*                             that never arrived (Restore::
\*                             merge_pending_at_trailer)
\*   - End                 <-> Restore::end's trailer check for awaited heads
\*   - Mark                <-> Restore::settle's walk and Restore::mark_merged
\*   - Shared              <-> Restore::block for a pending head
\*                             Restore::holds already
\*   - Late                <-> Restore::block, which merges the batch when a
\*                             pending head arrives it does not hold, then
\*                             Restore::merge_awaited
\* The head bound is a model of its own: BackupRestoreHeads, which asks
\* whether a record that would take a batch over BATCH_HEADS merges it first,
\* and lets one record over the count join an empty batch whole. This
\* model's Cap is the document bound only.
\*
\* Modelled: one head per document, a document's blocks as one store write.
\* Not modelled: the merge itself (BackupRestoreOrder), the APPLIED key's
\* mechanics and peers (BackupRestoreResume), bytes (WriteCap counts documents,
\* where the code's PUT_BYTES counts each held block's bytes and HELD_BLOCK
\* more), the head bound (BackupRestoreHeads), and the code's
\* shared-transaction rollback: a batch's heads merge in
\* transactions of up to MERGES, and a transaction that fails is undone and its
\* heads merged one by one. Both ways apply each head at most once and never a
\* refused one, which is what Merge(h), Finish and INV_ExactlyOnce say; a
\* rollback moves no invariant, so the model leaves a head either applied or
\* not, with the failure's document the first in file order.

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS Cap, WriteCap, MaxCrashes, Refused, RetryRefused, Missing,
          Awaited, LateHead, MarkAfterMerge, SettleBeforeLate, OwnError,
          PerHeadCheck, Capped, HeldNotLate, DeferRetried, Deferring

\* The file: three documents, each one head, then the late head of the first
\* (a chunk's delete), which depends on every document before it. After d1,
\* S: a block of d2 whose bytes match d1's head, a field set alike, which
\* the import holds already.
Docs == {"d1", "d2", "d3"}
\* LateHead adds the late head L; without it the file ends with the documents,
\* so the trailer's pending batch merges at the end of the file.
Stream == IF LateHead THEN <<"d1", "S", "d2", "d3", "L">>
                     ELSE <<"d1", "S", "d2", "d3">>
Heads == Docs \cup (IF LateHead THEN {"L"} ELSE {})
\* Where each head is in the file.
Place(h) == CHOOSE i \in 1..Len(Stream) : Stream[i] = h
Range(s) == {s[i] : i \in DOMAIN s}
\* The earliest document of a set in file order.
First(S) == CHOOSE h \in S : \A o \in S : Place(h) <= Place(o)

ASSUME Refused \subseteq Docs
\* A document whose record names a genesis block the file does not hold
\* fails that lookup at assembly, before any of its heads merges.
ASSUME Missing \subseteq Docs
\* A document whose ordinary head the file never holds has that head awaited
\* to the trailer; its later documents still merge, and the trailer judges it
\* missing at its place in the file. It is disjoint from the two above: its
\* head never merges or refuses.
ASSUME Awaited \subseteq Docs
ASSUME Awaited \cap Missing = {}
ASSUME Awaited \cap Refused = {}
\* The model has one late head, the first document's: a document whose head
\* never arrives has no late head, and a head that never arrives never
\* deferred.
ASSUME Awaited = {} \/ LateHead = FALSE
ASSUME Awaited \cap Deferring = {}
\* A head the retry refuses is one that deferred, and that refusal is the
\* head's: it never merges.
ASSUME RetryRefused \subseteq Deferring
ASSUME Deferring \subseteq Docs

VARIABLES pos,       \* records read this run
          pending,   \* the documents of the batch, in file order
          unflushed, \* the documents whose blocks are held, not yet stored
          held,      \* heads merged whose merged marks are not written
          phase,     \* read, flush, merging, mark, done or failed
          done,      \* heads of the settling batch whose merge ended
          deferred,  \* heads a shared transaction could not judge, waiting for it
          stored,    \* durable: documents whose blocks are stored
          merged,    \* durable: heads whose merge committed
          applies,   \* durable: how often each head's delta was applied
          marked,    \* durable: heads whose merged marks are written
          checked,   \* heads whose own checks ran
          assembled, \* heads of the batch looked up and queued to merge
          lookup_failed, \* the document whose head lookup failed, if any
          error,     \* the document the failed import names
          crashes,
          atLate     \* the heads merged when the late head merged
vars == <<pos, pending, unflushed, held, phase, done, deferred, stored, merged,
          applies, marked, checked, assembled, lookup_failed, error, crashes, atLate>>

Init ==
    /\ pos = 0
    /\ pending = <<>>
    /\ unflushed = {}
    /\ held = {}
    /\ phase = "read"
    /\ done = {}
    /\ deferred = {}
    /\ stored = {}
    /\ merged = {}
    /\ applies = [h \in Heads |-> 0]
    /\ marked = {}
    /\ checked = {}
    /\ assembled = {}
    /\ lookup_failed = {}
    /\ error = "none"
    /\ crashes = 0
    /\ atLate = {}

\* A document's record ends: it joins the pending batch, its blocks held. A
\* full batch merges.
Read ==
    /\ phase = "read" /\ pos < Len(Stream)
    /\ Stream[pos + 1] \in Docs
    /\ LET d == Stream[pos + 1] IN
       /\ pending' = Append(pending, d)
       /\ unflushed' = unflushed \cup {d}
       /\ phase' = CASE Capped /\ Len(pending) + 1 >= Cap -> "flush"
                      [] Capped /\ Cardinality(unflushed) + 1 >= WriteCap -> "write"
                      [] OTHER -> "read"
    /\ pos' = pos + 1
    /\ UNCHANGED <<held, done, stored, merged, applies, marked, checked, assembled, lookup_failed, error, crashes, atLate, deferred>>

\* The end of the file merges what is pending, and then the run is done. An
\* awaited head that never arrived fails the import with its document's own
\* error, the earliest awaited document in file order.
End ==
    /\ phase = "read" /\ pos = Len(Stream)
    /\ phase' = CASE pending # <<>> -> "flush"
                   [] Awaited # {} -> "failed"
                   [] OTHER -> "done"
    /\ error' = IF pending = <<>> /\ Awaited # {} THEN First(Awaited) ELSE error
    /\ UNCHANGED <<pos, pending, unflushed, held, done, stored, merged, applies, marked, checked, assembled, lookup_failed, crashes, atLate, deferred>>

\* Step 1: the batch's blocks stored, unmerged and pending.
Flush ==
    /\ phase = "flush"
    /\ stored' = stored \cup unflushed
    /\ unflushed' = {}
    /\ marked' = marked \cup (IF MarkAfterMerge THEN {} ELSE Range(pending))
    /\ phase' = "assemble"
    /\ assembled' = {}
    /\ lookup_failed' = {}
    /\ UNCHANGED <<pos, pending, held, done, merged, applies, checked, error, crashes, atLate, deferred>>

\* The batch's heads are looked up in file order: a document whose head the
\* file does not hold fails its lookup and stops the batch at itself, so only
\* the documents before it are queued to merge. The failure is at its file
\* position, weighed against the merge failures of the documents before it.
MissingInBatch(S) == {d \in S : d \in Missing}
Assembled(S) ==
    LET missings == MissingInBatch(S)
        queued == IF missings = {} THEN S
                  ELSE {d \in S : Place(d) < Place(First(missings))}
    \* An awaited head is not queued to merge, but it does not stop the
    \* later documents of the batch from being queued.
    IN queued \ Awaited
LookupFailed(S) ==
    LET missings == MissingInBatch(S)
    IN IF missings = {} THEN {} ELSE {First(missings)}

Assemble ==
    /\ phase = "assemble"
    /\ assembled' = Assembled(Range(pending))
    /\ lookup_failed' = LookupFailed(Range(pending))
    /\ phase' = "merging"
    /\ UNCHANGED <<pos, pending, unflushed, held, done, stored, merged, applies, marked, checked, error, crashes, atLate, deferred>>

\* The blocks held fill a store write before the batch is full: they are
\* stored, unmerged and pending, and the batch goes on.
StoreWrite ==
    /\ phase = "write"
    /\ stored' = stored \cup unflushed
    /\ unflushed' = {}
    /\ phase' = "read"
    /\ UNCHANGED <<pos, pending, held, done, merged, applies, marked, checked, assembled, lookup_failed, error, crashes, atLate, deferred>>

\* Whether the merge of `h` meets its own checks.
Checks(h) == PerHeadCheck \/ h = pending[1]

\* Step 2: one head's merge ends, in any order. One merged before (by a run
\* a crash stopped) applies nothing; a refused head merges nothing.
Merge(h) ==
    /\ phase = "merging"
    /\ h \in assembled \ done
    /\ done' = done \cup {h}
    /\ checked' = IF Checks(h) THEN checked \cup {h} ELSE checked
    \* A head the shared transaction cannot judge - its validator's view is a
    \* read transaction that cannot see a document merged in this one - is
    \* deferred, not refused: it is merged again alone once the batch's
    \* commits are visible. With DeferRetried not rung in, nothing merges it
    \* and the batch fails on a verdict that only needed another attempt.
    /\ IF h \in Deferring /\ Checks(h) /\ h \notin merged
       THEN /\ deferred' = deferred \cup {h}
            /\ UNCHANGED <<merged, applies>>
       ELSE /\ UNCHANGED deferred
            /\ IF h \in Refused /\ Checks(h)
               THEN UNCHANGED <<merged, applies>>
               ELSE /\ merged' = merged \cup {h}
                    /\ applies' = IF h \in merged THEN applies
                                  ELSE [applies EXCEPT ![h] = @ + 1]
    /\ UNCHANGED <<pos, pending, unflushed, held, phase, stored, marked, assembled, lookup_failed, error, crashes, atLate>>

\* The failures of the batch, each at its document's place in the file: the
\* refusals of its heads, the genesis lookup failure that stopped its
\* assembly, if any, and at the end of the file the awaited heads that never
\* arrived. A batch that ends before the trailer judges no awaited head yet:
\* its late head can still arrive later in the file.
Refusals == {h \in done : (h \in Refused \/ h \in RetryRefused) /\ h \notin merged}
FailedDocs == Refusals \cup lookup_failed
              \cup (IF pos = Len(Stream) THEN Awaited ELSE {})

\* Step 3: once every merge ended, the heads that merged wait for their
\* merged marks; a refusal fails the import with its document's error once
\* they are written.
Finish ==
    /\ phase = "merging"
    /\ assembled \subseteq done
    /\ DeferRetried => deferred = {}
    /\ held' = (Range(pending) \cap merged) \ marked
    /\ phase' = "mark"
    /\ IF FailedDocs = {}
       THEN /\ pending' = <<>> /\ done' = {}
            /\ UNCHANGED error
       ELSE /\ UNCHANGED <<pending, done>>
            /\ \E r \in FailedDocs : error' = IF OwnError THEN First(FailedDocs) ELSE r
    /\ UNCHANGED <<pos, unflushed, stored, merged, applies, marked, checked, assembled, lookup_failed, crashes, atLate, deferred>>

\* The batch's deferred heads merge again, each alone in a transaction of its
\* own, now that the documents they waited for have committed.
\* The retry's verdict is its own, not the first judgement's: the code calls
\* merge_one again, and the validator may still refuse. A head the retry
\* refuses joins Refused and is not applied; the rest merge.
Retry ==
    /\ DeferRetried
    /\ phase = "merging"
    /\ assembled \subseteq done
    /\ deferred # {}
    /\ LET retried == deferred \cap RetryRefused
           merged_here == deferred \ retried IN
       /\ merged' = merged \cup merged_here
       /\ applies' = [h \in Heads |-> IF h \in merged_here /\ h \notin merged
                                        THEN applies[h] + 1 ELSE applies[h]]
       /\ checked' = checked \cup deferred
       /\ deferred' = {}
       /\ UNCHANGED <<pos, pending, unflushed, held, phase, done, stored, marked, assembled, lookup_failed, error, crashes, atLate>>

\* The merged marks of the heads that merged are written, in a write of their
\* own after the merges committed.
Mark ==
    /\ phase = "mark"
    /\ marked' = marked \cup held
    /\ held' = {}
    /\ phase' = IF error = "none" THEN "read" ELSE "failed"
    /\ UNCHANGED <<pos, pending, unflushed, done, stored, merged, applies, checked, assembled, lookup_failed, error, crashes, atLate, deferred>>

\* A block the import holds already arrives: it is no late head, and the
\* batch goes on. Without HeldNotLate (the bug) a block whose CID is a
\* pending head ends the batch as a late head does, and a file whose
\* documents share blocks merges a few documents a transaction.
Shared ==
    /\ phase = "read" /\ pos < Len(Stream) /\ Stream[pos + 1] = "S"
    /\ pos' = pos + 1
    /\ phase' = IF ~HeldNotLate /\ pending # <<>> THEN "flush" ELSE "read"
    /\ UNCHANGED <<pending, unflushed, held, done, stored, merged, applies, marked, checked, assembled, lookup_failed, error, crashes, atLate, deferred>>

\* The late head arrives: the pending batch merges first, then the head is
\* stored and merged alone, and its merged marks written.
LateSettles ==
    /\ phase = "read" /\ pos < Len(Stream) /\ Stream[pos + 1] = "L"
    /\ SettleBeforeLate /\ pending # <<>>
    /\ phase' = "flush"
    /\ UNCHANGED <<pos, pending, unflushed, held, done, stored, merged, applies, marked, checked, assembled, lookup_failed, error, crashes, atLate, deferred>>

Late ==
    /\ phase = "read" /\ pos < Len(Stream) /\ Stream[pos + 1] = "L"
    /\ SettleBeforeLate => pending = <<>>
    /\ stored' = stored \cup {"L"}
    /\ checked' = checked \cup {"L"}
    /\ atLate' = IF "L" \in merged THEN atLate ELSE merged
    /\ merged' = merged \cup {"L"}
    /\ applies' = IF "L" \in merged THEN applies
                  ELSE [applies EXCEPT !["L"] = @ + 1]
    /\ held' = {"L"}
    /\ phase' = "mark"
    /\ pos' = pos + 1
    /\ UNCHANGED <<pending, unflushed, done, marked, assembled, lookup_failed, error, crashes, deferred>>

\* A crash: what the run held is gone, merged marks not written included,
\* and a new run starts the file again. The new run carries no error: a
\* failure is that run's, and a run that never failed has none.
Crash ==
    /\ crashes < MaxCrashes
    /\ phase \notin {"done", "failed"}
    /\ crashes' = crashes + 1
    /\ pos' = 0 /\ pending' = <<>> /\ unflushed' = {} /\ held' = {} /\ done' = {}
    /\ deferred' = {} /\ assembled' = {} /\ lookup_failed' = {}
    /\ phase' = "read"
    /\ error' = "none"
    /\ UNCHANGED <<stored, merged, applies, marked, checked, atLate>>

Stop == phase \in {"done", "failed"} /\ UNCHANGED vars

Next == Read \/ End \/ StoreWrite \/ Flush \/ Assemble \/ (\E h \in Heads : Merge(h)) \/ Retry
        \/ Finish \/ Mark \/ Shared \/ LateSettles \/ Late \/ Crash \/ Stop

Spec == Init /\ [][Next]_vars

TypeOK == /\ pos \in 0..Len(Stream)
          /\ Range(pending) \subseteq Docs
          /\ assembled \subseteq Docs
          /\ lookup_failed \subseteq Docs
          /\ held \subseteq Heads
          /\ deferred \subseteq Heads
          /\ marked \subseteq Heads /\ merged \subseteq Heads
          /\ error \in Heads \cup {"none"}

INV_MarkAfterData == marked \subseteq merged
INV_ExactlyOnce == \A h \in Heads : applies[h] <= 1
INV_Complete == phase = "done" =>
                    /\ merged = Heads /\ marked = Heads
                    /\ \A h \in Heads : applies[h] = 1
INV_LateAfterBefore == "L" \in merged => Docs \ Refused \subseteq atLate
INV_OwnError == phase = "failed" =>
                    error = First(FailedDocs)
INV_RefusedNeverMerged == merged \cap (Refused \cup RetryRefused) = {}
\* A deferred head is merged, never dropped: the batch it belonged to ends with
\* it applied exactly once, and a batch that had one is not marked done with
\* it outstanding.
INV_DeferredMerged == phase = "done" => deferred = {}
INV_Bounded == Len(pending) <= Cap /\ Cardinality(unflushed) <= WriteCap
\* A block the import holds never ends a batch.
INV_HeldKeepsBatch == phase = "flush" => (pos = 0 \/ Stream[pos] # "S")
====
