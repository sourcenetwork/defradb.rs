---- MODULE BackupRestorePrivateRuns ----
\* The story, in plain words.
\*
\* BackupRestorePrivate.tla follows one run of a backup import at a time. This
\* module follows two runs of the same file by the same caller at once, as
\* when an upload stalls and the caller sends the file again before the
\* first upload gives up. It asks one question: where does a run decide
\* whether a document it merges awaits its owner?
\*
\* Each run reads the file in order. When a document's record arrives, the
\* run notes whether the node has merged that document's first block yet
\* (Restore::created, "fresh"). Later, in its own transaction before the
\* document's merge, the run writes that the document awaits its owner
\* (Restore::flush, awaited.rs write); then the merge commits. Once every
\* relationship is stored, the run takes the file's records away and records
\* the file. The uploader may stop a run at any point; a stopped run settles
\* the document it is on (writes its record, then merges it) and does nothing
\* more.
\*
\* The danger: a run decides a document is fresh, then stalls; the other run
\* merges every document, stores every relationship, takes every record away
\* and records the file; the stalled run then writes its record and stops.
\* Nobody is left to take that record away, so the public document stays
\* closed for good, though the file is recorded.
\*
\* The fix: the write that records the document reads, in its own
\* transaction, whether the document is merged by then, and writes nothing
\* if it is (DecideInWrite). A merge of it that commits meanwhile makes that
\* write run again.
\*
\* The file holds two documents, in this order:
\*   - "owned": its owner relationship is in the file;
\*   - "open": no relationship names it, so it is public in the backup.
\*
\* What must never happen:
\*   1. the stranger reads "owned", which the backup does not make public
\*      (INV_NeverWider);
\*   2. once the file is recorded and both runs are over, "open" is still
\*      closed (INV_OpenOnFinish).
\*
\* Code it models:
\*   crates/database/db/src/backup/car_import/restore.rs Restore::created
\*     whether a document is fresh as its record arrives; Restore::flush
\*     writes the records before the merges; Restore::end releases, then
\*     records; Restore::stopped settles what ended and releases nothing
\*   crates/database/db/src/backup/car_import/restore/batch.rs
\*     Restore::stage_created stages a fresh document's record
\*   crates/database/db/src/backup/car_import/awaited.rs write  skips a
\*     document whose genesis the write reads as merged; release  takes the
\*     file's records away

EXTENDS Naturals

CONSTANTS
  DecideInWrite  \* TRUE when the write that records a document re-reads whether it is merged

ASSUME DecideInWrite \in BOOLEAN

\* The two runs of the file.
Runs == {1, 2}

\* The file's documents, in file order.
Order == <<"owned", "open">>

Docs == {"owned", "open"}

\* Where a run is: on a document ("decide" as its record arrives, "write"
\* for the transaction that records what it awaits, "merge" for its merge),
\* storing the relationships, releasing, recording, or over.
Phases == {"decide", "write", "merge", "rels", "release", "record", "done", "stopped"}

VARIABLES
  exists,   \* the documents the node holds merged
  owner,    \* the documents whose owner relationship the node holds
  awaited,  \* the documents a record of this file says await their owner
  recorded, \* TRUE once the file is recorded
  pc,       \* each run's phase
  cur,      \* each run's place in the file
  fresh,    \* each run's note, as the current record arrived, that the node had not merged it
  halting   \* each run told to stop once it settles the current document

vars == <<exists, owner, awaited, recorded, pc, cur, fresh, halting>>

TypeOK ==
  /\ exists \subseteq Docs
  /\ owner \subseteq Docs
  /\ awaited \subseteq Docs
  /\ recorded \in BOOLEAN
  /\ pc \in [Runs -> Phases]
  /\ cur \in [Runs -> 1..2]
  /\ fresh \in [Runs -> BOOLEAN]
  /\ halting \in [Runs -> BOOLEAN]

\* What a stranger reads: a merged document with no owner and no record that
\* it awaits one.
Readable(d) ==
  /\ d \in exists
  /\ d \notin owner
  /\ d \notin awaited

Cur(r) == Order[cur[r]]

Init ==
  /\ exists = {}
  /\ owner = {}
  /\ awaited = {}
  /\ recorded = FALSE
  /\ pc = [r \in Runs |-> "decide"]
  /\ cur = [r \in Runs |-> 1]
  /\ fresh = [r \in Runs |-> FALSE]
  /\ halting = [r \in Runs |-> FALSE]

\* The document's record arrives: the run notes whether it is fresh.
Decide(r) ==
  /\ pc[r] = "decide"
  /\ fresh' = [fresh EXCEPT ![r] = Cur(r) \notin exists]
  /\ pc' = [pc EXCEPT ![r] = "write"]
  /\ UNCHANGED <<exists, owner, awaited, recorded, cur, halting>>

\* The transaction before the merge records that a fresh document awaits
\* its owner; with the fix, only if that transaction reads it unmerged.
Write(r) ==
  /\ pc[r] = "write"
  /\ awaited' = IF fresh[r] /\ (DecideInWrite => Cur(r) \notin exists)
                THEN awaited \cup {Cur(r)}
                ELSE awaited
  /\ pc' = [pc EXCEPT ![r] = "merge"]
  /\ UNCHANGED <<exists, owner, recorded, cur, fresh, halting>>

\* The document's merge commits; a run told to stop stops here.
Merge(r) ==
  /\ pc[r] = "merge"
  /\ exists' = exists \cup {Cur(r)}
  /\ IF halting[r]
     THEN /\ pc' = [pc EXCEPT ![r] = "stopped"]
          /\ cur' = cur
     ELSE IF cur[r] = 2
          THEN /\ pc' = [pc EXCEPT ![r] = "rels"]
               /\ cur' = cur
          ELSE /\ pc' = [pc EXCEPT ![r] = "decide"]
               /\ cur' = [cur EXCEPT ![r] = 2]
  /\ UNCHANGED <<owner, awaited, recorded, fresh, halting>>

\* Every relationship of the file is stored; one already held is accepted.
Rels(r) ==
  /\ pc[r] = "rels"
  /\ owner' = {"owned"}
  /\ pc' = [pc EXCEPT ![r] = "release"]
  /\ UNCHANGED <<exists, awaited, recorded, cur, fresh, halting>>

\* The run takes every record of the file away, in a transaction that
\* reads them all.
Release(r) ==
  /\ pc[r] = "release"
  /\ awaited' = {}
  /\ pc' = [pc EXCEPT ![r] = "record"]
  /\ UNCHANGED <<exists, owner, recorded, cur, fresh, halting>>

Record(r) ==
  /\ pc[r] = "record"
  /\ recorded' = TRUE
  /\ pc' = [pc EXCEPT ![r] = "done"]
  /\ UNCHANGED <<exists, owner, awaited, cur, fresh, halting>>

\* The uploader stops a run: between documents or after them it stops at
\* once; on a document it settles that document first.
Stop(r) ==
  \/ /\ pc[r] \in {"decide", "rels", "release", "record"}
     /\ pc' = [pc EXCEPT ![r] = "stopped"]
     /\ UNCHANGED <<exists, owner, awaited, recorded, cur, fresh, halting>>
  \/ /\ pc[r] \in {"write", "merge"}
     /\ ~halting[r]
     /\ halting' = [halting EXCEPT ![r] = TRUE]
     /\ UNCHANGED <<exists, owner, awaited, recorded, pc, cur, fresh>>

Over == \A r \in Runs : pc[r] \in {"done", "stopped"}

Done ==
  /\ Over
  /\ UNCHANGED vars

Next ==
  \/ \E r \in Runs :
       Decide(r) \/ Write(r) \/ Merge(r) \/ Rels(r) \/ Release(r) \/ Record(r) \/ Stop(r)
  \/ Done

Spec == Init /\ [][Next]_vars

\* The stranger never reads the document the backup gives an owner.
INV_NeverWider == ~Readable("owned")

\* Once the file is recorded and neither run is going on, the document the
\* backup leaves public is public.
INV_OpenOnFinish == (recorded /\ Over) => Readable("open")

====
