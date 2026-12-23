---- MODULE BackupRestoreHeads ----
\* The story, in plain words.
\*
\* A restore holds a batch's documents pending and merges them together. The
\* batch is bounded twice: by documents (BackupRestoreBatch's Cap) and by the
\* heads those documents name. This model is only the head bound.
\*
\* One record (a DocRecord or CollRecord) names a list of heads, and one head
\* is one block to merge. A record can name very many: a 32 MiB record of CIDs
\* is about 254,200. So the bound cannot be met by looking at the batch alone
\* when a record arrives: the record's own size must be counted before it
\* joins, or two records each under the bound take a batch over it.
\*
\* The guard: before a record's span joins the batch, if the batch holds
\* anything and its heads plus the span's would exceed HeadCap, the batch
\* merges first. That splits records that are each fine but jointly over.
\*
\* The exception: the head count is checked only between records, so one
\* record over HeadCap joins an empty batch whole. In the code, when its
\* held heads pass the byte bound (not modelled here), `Restore::heads` in
\* crates/database/db/src/backup/car_import/restore/batch.rs splits it inside
\* its span; otherwise it merges whole. Here a record is one indivisible
\* count, bounded by RecordCap.
\*
\* What must never happen:
\*   1. a batch that holds more than HeadCap heads when it holds more than one
\*      record's - INV_HeadsBound, and the same for every batch merged -
\*      INV_MergedBounded.
\*
\* The guard, and its RED:
\*   - Capped: a record that would take the batch over HeadCap merges it
\*     first. Red_Uncapped drops the check (INV_HeadsBound).
\*
\* Correspondence to code (crates/database/db/src/backup/car_import/restore/batch.rs
\* Restore::end_span):
\*   - Add    <-> end_span's check before the span joins the pending batch,
\*               counting the incoming span's own heads: a batch with
\*               something pending whose heads plus the span's exceed
\*               BATCH_HEADS merges first (Restore::merge_pending)
\*   - Merge  <-> Restore::merge_pending
\*   - Stop   <-> the end of the file with nothing pending
\* Modelled: only the head counts, one number per record; a record's heads as
\* one indivisible list. Not modelled: bytes, documents (BackupRestoreBatch),
\* merging and marking, or a crash.

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS HeadCap,   \* BATCH_HEADS: the most heads a batch of records holds
          RecordCap, \* the most heads one record can name (the 32 MiB cap)
          Over,      \* TRUE: the file has one record over HeadCap alone
          Capped     \* the pre-push guard; FALSE is the RED

\* Each record's head count, in file order. Records each under the cap whose
\* sum is over it, or one record over the cap alone and two small ones after.
\* The cfgs cannot carry a sequence, so the file is chosen here.
Records == IF Over THEN <<9, 3, 2>> ELSE <<3, 3, 1>>

ASSUME \A i \in DOMAIN Records : Records[i] <= RecordCap

\* The heads a run of records names.
RECURSIVE HeadCount(_)
HeadCount(s) == IF s = <<>> THEN 0 ELSE s[1] + HeadCount(SubSeq(s, 2, Len(s)))

VARIABLES pos,       \* records read
          pending,   \* the head counts of the records in the pending batch
          batches    \* durable: <<records, heads>> for each batch merged

vars == <<pos, pending, batches>>

Init ==
    /\ pos = 0
    /\ pending = <<>>
    /\ batches = {}

\* A record's span ends. With the guard, a record that would take the batch
\* over HeadCap merges it first; a record alone joins whatever its size.
Add ==
    /\ pos < Len(Records)
    /\ LET n == Records[pos + 1] IN
       /\ Capped => (pending = <<>> \/ HeadCount(pending) + n <= HeadCap)
       /\ pending' = Append(pending, n)
       /\ pos' = pos + 1
    /\ UNCHANGED batches

\* The pending batch merges: what it held, and how many heads in all.
Merge ==
    /\ pending # <<>>
    /\ batches' = batches \cup {<<Len(pending), HeadCount(pending)>>}
    /\ pending' = <<>>
    /\ UNCHANGED pos

Stop ==
    /\ pos = Len(Records)
    /\ pending = <<>>
    /\ UNCHANGED vars

Next == Add \/ Merge \/ Stop

Spec == Init /\ [][Next]_vars

TypeOK ==
    /\ pos \in 0..Len(Records)
    /\ pending \in Seq(0..RecordCap)

\* A batch never holds more than HeadCap heads, unless it is one record's.
INV_HeadsBound == HeadCount(pending) <= HeadCap \/ Len(pending) <= 1

\* Every batch merged holds at most HeadCap heads, unless it was one record's.
INV_MergedBounded ==
    \A b \in batches : b[2] <= HeadCap \/ b[1] <= 1

\* A batch that is one record's is bounded by that record's own cap. The cap
\* limits one record, so a batch of several records is bounded by HeadCap
\* instead (INV_MergedBounded).
INV_RecordBounded ==
    \A b \in batches : b[1] = 1 => b[2] <= RecordCap
====
