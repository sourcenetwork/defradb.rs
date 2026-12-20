---- MODULE BackupSnapshot ----
\* The story, in plain words.
\*
\* A node holds two documents. Each document's history is a small DAG of
\* blocks: a genesis composite block that links a field block, and an update
\* that adds a composite block on top of the composite head and a field block
\* on top of the field head. One document is signed and one of its fields is
\* encrypted, so its update also adds a signature block (a leaf its composite
\* links) and an encryption block (a leaf its field block links).
\*
\* Who acts:
\*   - the writers, which commit a document's update at any moment, before or
\*     during the export: the new blocks appear and the document's one head
\*     set moves forward to them;
\*   - the downsampling GC, which deletes a document's old blocks once that
\*     document has been updated. It deletes blocks the head set no longer
\*     names, but the kept blocks still link them, so a kept block can name a
\*     block that is gone: pruned history;
\*   - the export, which first records the store as it is at that moment, then
\*     goes document by document. It writes the document's DocEntry record
\*     naming the heads it reads, then walks the blocks those heads reach -
\*     heads, links, signature and encryption too - in a fixed order, and
\*     writes each into the CAR archive. The walk only follows a block whose
\*     parent it has already written, so it visits a block if and only if the
\*     document's heads reach it.
\*
\* What must never happen:
\*   1. a finished, successful export that lists a document but does not hold
\*      every block that document's DocEntry heads reach, leaves included -
\*      INV_ClosedArchive. One read picture for the whole export makes a
\*      success closed: nothing the writers and the GC do afterwards changes
\*      what the export sees;
\*   2. an export that met a block the store no longer holds succeeding, or
\*      failing without naming that document - INV_PrunedRefused. A walk that
\*      meets pruned history fails the export and names the document; the
\*      export never succeeds with a hole;
\*   3. an export refusing a document for history that was whole when the
\*      export started - INV_NoFalsePruned. A prune during the export never
\*      turns a completable export into a failed one: every block the walk
\*      reports missing was already pruned when the export started.
\*
\* One more thing must never happen: the export must never get stuck. A
\* document can be refused before its DocEntry is ever written, because the
\* walk may start before the export reaches the record. Write(d1), Prune(G1),
\* Start, Seed(d1) and four Walk(d1) steps are enough: the fourth walk step
\* meets G1, pruned before the export started, refuses d1, and Entry will
\* never write a record for it. If the finish step demanded that record
\* anyway, no action would be left and the run would hang with outcome
\* "running" and nobody named. So the model asks for a DocEntry only of a
\* document that closes (Close checks it) and of one that was not refused.
\* Because a finished export is a real end, the model says so with Done - a
\* step that does nothing - and the GREEN configuration runs with deadlock
\* checking on: a state with no step left that is not finished is an error.
\* That checks the export never gets stuck, not that it ends (nothing forces
\* a step to be taken). The bug is itself a guard, RefusedNeedsEntry, with a
\* RED configuration that plants it (Red_RefusedNeedsEntry) and is caught by
\* exactly that deadlock.
\*
\* The guards, each with a RED configuration that removes or breaks it:
\*   - SnapshotRead: the export records one picture of the store when it
\*     starts and reads only that picture. A RED configuration reads the live
\*     store at every step instead (Red_NoSnapshot), so what the export sees
\*     keeps moving under it, and it loses the export two ways:
\*       * the heads a DocEntry names and the heads a walk starts from are two
\*         separate live reads, so a writer that commits between them leaves
\*         the archive closed over the older heads while the DocEntry names
\*         the newer ones: the archive has a hole and the export succeeds
\*         anyway (INV_ClosedArchive);
\*       * the walk reads blocks live too, so the GC can prune a block after
\*         the export started and before the walk reaches it: the walk meets a
\*         hole in history that was whole when the export began, refuses the
\*         document and fails the export, so a prune turned a completable
\*         export into a failed one (INV_NoFalsePruned).
\*   - CheckMissing: a missing block refuses its document and fails the
\*     export, naming the document. A RED configuration skips the missing
\*     block silently (Red_NoPrunedCheck). The document closes around the
\*     hole, the export succeeds, and both INV_PrunedRefused (a successful
\*     export recorded a hole) and INV_ClosedArchive (the hole is inside the
\*     DocEntry's reach) fail.
\*   - RefusedNeedsEntry is the bug, not the contract: with it the finish step
\*     also demands the DocEntry of a refused document, which Entry never
\*     writes once that document is refused. Start, then let each document's
\*     walk meet history the GC pruned before the export started, neither
\*     DocEntry written: every walk has ended and nothing is enabled, so the
\*     run deadlocks instead of finishing (Red_RefusedNeedsEntry).
\*
\* What is abstracted: two documents and one update each, so a head set is
\* either its old or its new heads; the GC deletes only old blocks, only after
\* the update that superseded them, and never touches a head set; the export
\* visits one block per step in a fixed topological order and may read a
\* document's heads at any point between starting and closing it. Left out:
\* pages, byte counts, compression and the archive trailer, the refusal of
\* encryption blocks without `--include-keys`, and the resume path. The
\* incremental backup that names this export's trailer is a later issue
\* (#4116).
\*
\* Code it models:
\*   crates/database/db/src/block/heads/document.rs load (the head
\*     set in one point read), document::live_cids (the live heads) and
\*     document::commit (a write blind-merges the set and supersedes the heads
\*     it built on)
\*   crates/database/db/src/block/builder/write.rs write_document_blocks (the
\*     document's composite, its field blocks, the signature block and the
\*     encryption block; an update's composite is built on the live heads)
\*   crates/database/db/src/downsample/gc.rs gc_downsample_histories_as and
\*     prune_source_doc_history (the downsample GC that deletes old history)
\*   crates/database/db/src/collection/ops/prune_history.rs prune_doc_in
\*     (the @retention(maxDepth: N) pruning, the other path that deletes old
\*     composites and the blocks they own; the model's Prune step is either)
\*   crates/database/db/src/block/cleanup.rs delete_owned_dag_for_owners and
\*     referenced_blocks (the history cleanup that deletes blocks no document
\*     owns any more while kept blocks still link them)
\*   crates/database/db/src/backup/car_export/run.rs export (one read-only
\*     snapshot for the whole export) and check_documents (the refusal of
\*     every document whose walk met a missing block, naming them, before
\*     any byte of the file), with
\*     crates/database/db/src/backup/car_export/document.rs walk (the walk
\*     over heads, links, signature and encryption) and
\*     crates/database/db/src/backup/car_export/docs.rs heads (a document's
\*     head set in one point read)

EXTENDS Naturals, FiniteSets, Sequences

CONSTANTS
  SnapshotRead,      \* TRUE: the export reads one picture opened at its start
  CheckMissing,      \* TRUE: a block the walk cannot find refuses its document
  RefusedNeedsEntry  \* FALSE: the contract; TRUE plants the bug that makes the
                     \* finish step demand a DocEntry from a refused document

\* The two documents the node holds.
Docs == {"d1", "d2"}

\* Every block of both documents' DAGs. d1's update is signed and one of its
\* fields is encrypted; d2's is neither.
Blocks == {"G1", "A1", "C1", "A2", "S1", "E2", "G2", "B1", "C2", "B2"}

\* The blocks a document has before its update: its genesis composite block
\* and the field block that composite links.
Genesis(d) ==
  IF d = "d1" THEN {"G1", "A1"} ELSE {"G2", "B1"}

\* The blocks one document's update adds. d1 adds its composite, the field
\* block it links, the signature block that signs the composite and the
\* encryption block that seals the field delta; d2 adds its composite and the
\* field block it links.
Added(d) ==
  IF d = "d1" THEN {"C1", "A2", "S1", "E2"} ELSE {"C2", "B2"}

\* What each block links: a composite's heads and the field block, signature
\* block and (for a field block) encryption block it carries. A leaf links
\* nothing.
Edges(b) ==
  CASE b = "G1" -> {"A1"}              \* the genesis composite links its field block
    [] b = "C1" -> {"G1", "A2", "S1"}  \* its head, the field block it links, its signature
    [] b = "A2" -> {"A1", "E2"}        \* its field head and its encryption block
    [] b = "G2" -> {"B1"}              \* d2's genesis composite links its field block
    [] b = "C2" -> {"G2", "B2"}        \* d2's composite: its head and the field block it links
    [] b = "B2" -> {"B1"}              \* d2's new field block links the old one
    [] OTHER    -> {}                  \* a genesis field block, or a leaf

\* Every block links only blocks of the model, so a walk stays inside it and
\* the closure below terminates.
ASSUME \A b \in Blocks : Edges(b) \subseteq Blocks

\* Every block reachable from a set of blocks, that set's blocks included.
RECURSIVE Reach(_)
\* A set reaches itself plus whatever its blocks reach.
Reach(S) == S \cup UNION { Reach(Edges(b)) : b \in S }

\* The order one document's blocks are visited in: heads first, and every
\* block after the blocks that link it, so a walk never visits a block whose
\* parent it has not written.
Order(d) ==
  IF d = "d1"
  THEN <<"C1", "A2", "S1", "G1", "E2", "A1">>
  ELSE <<"C2", "B2", "G2", "B1">>

\* Every block to visit comes after the block that links it, so a block is
\* only ever reachable from an already written one.
ASSUME \A d \in Docs :
         \A i, j \in 1..Len(Order(d)) :
           Order(d)[j] \in Edges(Order(d)[i]) => i < j

\* The old blocks the GC may delete: each document's genesis composite and
\* genesis field block, once that document has been updated.
Prunable == {"G1", "A1", "G2", "B1"}

\* The heads a document had before its update: its genesis composite and the
\* field block that composite links.
OldHeads(d) == Genesis(d)

\* The heads a document has after its update: the new composite and the new
\* field block. A signature or encryption block is never a head.
NewHeads(d) ==
  IF d = "d1" THEN {"C1", "A2"} ELSE {"C2", "B2"}

\* A document's possible head sets.
HeadSets(d) == {OldHeads(d), NewHeads(d)}

VARIABLES
  written,      \* written[d]: d's update has committed and its heads moved
  pruned,       \* the old blocks the GC has deleted so far
  started,      \* the export has recorded the store as it was when it began
  startWritten, \* the write state at that moment
  startPruned,  \* the pruning state at that moment
  entry,        \* entry[d]: the heads d's DocEntry names ({} before it is written)
  seed,         \* seed[d]: the heads d's walk started from ({} before it starts)
  at,           \* at[d]: how many blocks of d's order the walk has passed
  emitted,      \* emitted[d]: the blocks the archive holds for d
  missing,      \* missing[d]: the blocks d's walk needed and did not find
  status,       \* status[d]: "wait", "walk", "closed" or "refused"
  outcome,      \* "running" while the export runs, then "ok" or "failed"
  named         \* the documents a finished export names as failed

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ written \in [Docs -> BOOLEAN]
  /\ pruned \subseteq Prunable
  /\ started \in BOOLEAN
  /\ startWritten \in [Docs -> BOOLEAN]
  /\ startPruned \subseteq Prunable
  /\ \A d \in Docs : entry[d] \in HeadSets(d) \cup {{}}
  /\ \A d \in Docs : seed[d] \in HeadSets(d) \cup {{}}
  /\ \A d \in Docs : at[d] \in 0..Len(Order(d))
  /\ \A d \in Docs : emitted[d] \subseteq Genesis(d) \cup Added(d)
  /\ \A d \in Docs : missing[d] \subseteq Genesis(d) \cup Added(d)
  /\ status \in [Docs -> {"wait", "walk", "closed", "refused"}]
  /\ outcome \in {"running", "ok", "failed"}
  /\ named \subseteq Docs

\* The whole state in one tuple, so a step that touches one part can leave the
\* rest alone.
vars == <<written, pruned, started, startWritten, startPruned, entry, seed, at,
          emitted, missing, status, outcome, named>>

\* The blocks the store holds now: every genesis block not pruned yet, plus
\* the blocks of each document whose update has committed.
Store ==
  { b \in Blocks :
      \/ \E d \in Docs : b \in Genesis(d) /\ b \notin pruned   \* a genesis block still there
      \/ \E d \in Docs : written[d] /\ b \in Added(d) }        \* a block of a committed update

\* The blocks the store held when the export started: the state its first read
\* records. With SnapshotRead every read the export makes shows this state;
\* without it, this is only what INV_NoFalsePruned compares a miss against.
StartStore ==
  { b \in Blocks :
      \/ \E d \in Docs : b \in Genesis(d) /\ b \notin startPruned
      \/ \E d \in Docs : startWritten[d] /\ b \in Added(d) }

\* The heads the live head set names for a document now.
LiveHeads(d) == IF written[d] THEN NewHeads(d) ELSE OldHeads(d)

\* The heads the head set named when the export started.
StartHeads(d) == IF startWritten[d] THEN NewHeads(d) ELSE OldHeads(d)

\* The export may read once it has started: it always records the store at
\* that moment, whether or not it goes on to read that picture.
Readable == started

\* The heads a step reads: the heads at the export's start when it keeps a
\* picture, the live head set at this very step when it does not.
Here(d) == IF SnapshotRead THEN StartHeads(d) ELSE LiveHeads(d)

\* The blocks a step reads: the picture's blocks, or the live store at this
\* very step.
ReadStore == IF SnapshotRead THEN StartStore ELSE Store

\* The blocks d's walk may still visit: its seed heads plus everything the
\* blocks it has already written link.
Reached(d) == seed[d] \cup UNION { Edges(b) : b \in emitted[d] }

\* Nothing has happened: no update, no pruning, no export.
Init ==
  /\ written = [d \in Docs |-> FALSE]     \* no update has committed
  /\ pruned = {}                          \* nothing pruned
  /\ started = FALSE                      \* the export has not started
  /\ startWritten = [d \in Docs |-> FALSE] \* the state at the start, unrecorded
  /\ startPruned = {}                     \* the state at the start, unrecorded
  /\ entry = [d \in Docs |-> {}]          \* no DocEntry written
  /\ seed = [d \in Docs |-> {}]           \* no walk started
  /\ at = [d \in Docs |-> 0]              \* no block visited
  /\ emitted = [d \in Docs |-> {}]        \* the archive is empty
  /\ missing = [d \in Docs |-> {}]        \* nothing missing
  /\ status = [d \in Docs |-> "wait"]     \* every document is still to be reached
  /\ outcome = "running"                  \* the export is running
  /\ named = {}                           \* nothing named yet

\* A writer commits a document's update: its new blocks appear and the head
\* set moves forward to them. This can happen before or during the export.
Write(d) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ ~written[d]                          \* this document's update has not committed
  /\ written' = [written EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<pruned, started, startWritten, startPruned, entry, seed, at,
                 emitted, missing, status, outcome, named>>

\* The GC deletes one old block of a document that has been updated. It
\* deletes nothing a head set still names, and it does not touch the head sets
\* or the blocks that link the deleted block.
Prune(b) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ b \in Prunable                       \* an old block is a candidate
  /\ b \notin pruned                      \* and it is still there
  /\ \E d \in Docs : written[d] /\ b \in OldHeads(d)  \* its document was updated first
  /\ pruned' = pruned \cup {b}            \* the block is gone from the store
  /\ UNCHANGED <<written, started, startWritten, startPruned, entry, seed, at,
                 emitted, missing, status, outcome, named>>

\* The export starts and records the store as it was at this moment: which
\* documents were updated and which old blocks the GC had already pruned.
\* With SnapshotRead every read from here on shows exactly this state; without
\* it, the record is only what INV_NoFalsePruned compares each miss against,
\* and every read sees the live store.
Start ==
  /\ outcome = "running"                  \* the export has not finished
  /\ ~started                             \* it has not started yet
  /\ started' = TRUE                      \* it has started now
  /\ startWritten' = written              \* the writes it found
  /\ startPruned' = pruned                \* the pruning it found
  /\ UNCHANGED <<written, pruned, entry, seed, at, emitted, missing, status,
                 outcome, named>>

\* The export reaches a document and writes its DocEntry record, naming the
\* heads it reads now. With one picture this read and the walk's read are the
\* same picture, so their order cannot matter. Without one they are two reads
\* of a moving head set: a commit between them leaves the DocEntry naming
\* heads the walk never started from.
Entry(d) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ Readable                             \* the export may read
  /\ status[d] \in {"wait", "walk"}       \* reached, walk started or not
  /\ entry[d] = {}                        \* its DocEntry is not written yet
  /\ entry' = [entry EXCEPT ![d] = Here(d)]  \* it names the heads read now
  /\ UNCHANGED <<written, pruned, started, startWritten, startPruned, seed, at,
                 emitted, missing, status, outcome, named>>

\* The walk for a document starts from the heads it reads now, which are the
\* first blocks it must visit.
Seed(d) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ Readable                             \* the export may read
  /\ status[d] = "wait"                   \* the document is still to be reached
  /\ seed' = [seed EXCEPT ![d] = Here(d)] \* the heads it starts from
  /\ at' = [at EXCEPT ![d] = 0]           \* it has visited nothing yet
  /\ status' = [status EXCEPT ![d] = "walk"] \* its walk is running
  /\ UNCHANGED <<written, pruned, started, startWritten, startPruned, entry,
                 emitted, missing, outcome, named>>

\* The walk passes one block of the document's order. It visits the block only
\* if the heads reach it; then it reads the block (from the picture, or
\* freshly from the live store when there is none). A block that is there is
\* written out. A block that is gone is a hole: with CheckMissing the document
\* is refused and its walk stops; without it the block is skipped and the walk
\* goes on as if the history were complete.
Walk(d) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ Readable                             \* the export may read
  /\ status[d] = "walk"                   \* the document's walk is running
  /\ at[d] < Len(Order(d))                \* and it has a position left to pass
  /\ LET b == Order(d)[at[d] + 1] IN      \* the block it passes now
     /\ IF b \notin Reached(d)            \* the heads do not reach it
        THEN UNCHANGED <<emitted, missing, status>>   \* so it is not visited
        ELSE IF b \in ReadStore           \* the heads reach it and it is there
        THEN /\ emitted' = [emitted EXCEPT ![d] = emitted[d] \cup {b}]  \* write it out
             /\ UNCHANGED <<missing, status>>                        \* nothing is missing
        ELSE IF CheckMissing               \* the heads reach it and it is gone
        THEN /\ missing' = [missing EXCEPT ![d] = missing[d] \cup {b}]  \* record the hole
             /\ emitted' = emitted                                    \* write nothing
             /\ status' = [status EXCEPT ![d] = "refused"]            \* the document is refused
        ELSE /\ missing' = [missing EXCEPT ![d] = missing[d] \cup {b}]  \* the bug: note the hole
             /\ emitted' = emitted                                    \* write nothing
             /\ UNCHANGED status                                     \* and walk on past it
  /\ at' = [at EXCEPT ![d] = at[d] + 1]   \* the position is passed either way
  /\ UNCHANGED <<written, pruned, started, startWritten, startPruned, entry,
                 seed, outcome, named>>

\* The document's walk has passed every block of its order, so its archive
\* segment closes. A document closes only once its DocEntry is written.
Close(d) ==
  /\ outcome = "running"                  \* the export has not finished
  /\ status[d] = "walk"                   \* the document's walk is running
  /\ at[d] = Len(Order(d))                \* and it has passed everything
  /\ entry[d] # {}                        \* its DocEntry is written
  /\ status' = [status EXCEPT ![d] = "closed"]  \* the segment is closed
  /\ UNCHANGED <<written, pruned, started, startWritten, startPruned, entry,
                 seed, at, emitted, missing, outcome, named>>

\* The export ends. It succeeds when no document's walk was refused; otherwise
\* it fails and names every refused document. Every document must have been
\* reached and its walk ended. A closed document must have its DocEntry; a
\* refused one need not, because the walk can refuse it before the export ever
\* reaches its DocEntry, and Entry will never write one then. (RefusedNeedsEntry
\* is the bug: it demands that DocEntry anyway, and the export can never end.)
Finish ==
  /\ outcome = "running"                                  \* the export has not finished
  /\ \A d \in Docs : status[d] # "wait"                   \* every document was reached
  /\ \A d \in Docs : status[d] \in {"closed", "refused"}  \* and every walk ended
  /\ \A d \in Docs :                                      \* and it has what it owes
       \/ entry[d] # {}                                   \* the DocEntry it wrote
       \/ status[d] = "refused" /\ ~RefusedNeedsEntry     \* or a refusal, which owes no record
  /\ outcome' = IF \E d \in Docs : status[d] = "refused"  \* a refusal fails the export
                THEN "failed" ELSE "ok"                    \* nothing refused: it succeeds
  /\ named' = { d \in Docs : status[d] = "refused" }       \* it names the refused documents
  /\ UNCHANGED <<written, pruned, started, startWritten, startPruned, entry,
                 seed, at, emitted, missing, status>>

\* A finished export does nothing more.
Done == outcome # "running" /\ UNCHANGED vars

\* Every action any actor may take, in any order.
Next ==
  \/ \E d \in Docs : Write(d)     \* a writer commits a document's update
  \/ \E b \in Prunable : Prune(b) \* the GC deletes an old block
  \/ Start                        \* the export records the store and starts
  \/ \E d \in Docs : Entry(d)     \* it writes a document's DocEntry
  \/ \E d \in Docs : Seed(d)      \* it starts that document's walk
  \/ \E d \in Docs : Walk(d)      \* it passes one block of the walk
  \/ \E d \in Docs : Close(d)     \* it closes the document's segment
  \/ Finish                       \* it ends
  \/ Done                         \* a finished export does nothing more

\* The model: the actions above, in any order, or nothing once they settle.
Spec == Init /\ [][Next]_vars

\* A finished, successful export holds every block its listed documents' heads
\* reach, leaves included: no successful archive has a hole in it.
INV_ClosedArchive ==
  outcome = "ok" =>
    \A d \in Docs : entry[d] # {} => Reach(entry[d]) \subseteq emitted[d]

\* An export that met a missing block never succeeds, and a failed export
\* names exactly the documents whose walks met one.
INV_PrunedRefused ==
  /\ (outcome = "ok" => \A d \in Docs : missing[d] = {})
  /\ (outcome = "failed" => named = { d \in Docs : missing[d] # {} })

\* Every block the export reports missing was already pruned when it started:
\* a prune during the export never turns a completable export into a failed
\* one, and a document is refused only for history that was already gone.
INV_NoFalsePruned ==
  \A d \in Docs : missing[d] \subseteq startPruned

====
