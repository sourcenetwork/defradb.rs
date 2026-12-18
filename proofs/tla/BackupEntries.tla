---- MODULE BackupEntries ----
\* The story, in plain words.
\*
\* A chain is a full backup and the incrementals taken after it. A file holds
\* a document entry only for the documents it changed: the full backup names
\* every document the node had, an incremental names only the documents whose
\* heads differ from the chain's (a new document included), and no entry at
\* all for a document the chain already holds as the node has it. A document
\* the node has purged since the chain's last entry is named with an empty
\* head set (PURGE), which supersedes the chain's entry and tells a restore
\* to leave it out.
\*
\* What must never happen: a restore that yields a document the node does not
\* hold, or misses one it does, or gives one another head - INV_RestoredIsState.
\* An incremental's size follows the change only because unchanged documents
\* carry no entry, so a restore that read the newest file alone would drop
\* every document the last incremental did not touch: Red_LastFileOnly is that
\* bug. A restore that read the base alone would give back every changed
\* document as it was when the chain began: Red_FirstFileOnly is that one, and
\* it is why a document's heads must be distinct from one file to the next for
\* the model to tell the two reads apart at all. A writer that leaves out a
\* purged document's entry looks like it wrote nothing changed, so a restore
\* keeps the chain's head: Red_OmittedPurge is that bug.
\*
\* The source state is independent of the files: it is what the node holds at
\* the point a file is written, and it is the expectation a restore is checked
\* against. A file's entry for a document is then one of:
\*   - a head value HeadAt(d, i): the document changed at file i and now has
\*     that head (one value per file, so a later change is distinguishable);
\*   - PURGE: the document was held before and the node no longer holds it
\*     (an entry naming an empty head set, as the Rust export writes);
\*   - NONE: no entry for this document, so the chain's earlier state stands.
\* A file's entries are chosen from the next source state: an unchanged
\* document is NONE, a changed one names its new head, and a purge names PURGE,
\* except for the RED writer that omits the purge entry.
\*
\* The restore merge: one cursor a file, each in DocID order; the smallest
\* DocID the cursors hold is taken, every cursor holding it yields its entry,
\* and the last file's entry is the document's state. A document whose last
\* naming entry is PURGE is absent. A document no file names is not in the
\* chain. The model's restore is that merge, spelled over the files' functions
\* rather than cursors, since the files are complete here.
\*
\* What is abstracted: the DocID order and the cursors, the exact blocks of a
\* head, and the walk that decides what a changed document carries (that is
\* BackupIncremental). The files are complete here, so the merge is spelled
\* over their functions; a file writes its chunk documents before the others,
\* so the export reads a file's parts apart and each part is DocID-ordered.
\* Left out: collections, the prelude, and the trailer.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/chain.rs Merge, ChainView, check;
\*   crates/database/db/src/backup/car_export/run.rs write_documents,
\*     write_collections (empty-head entries for purged documents);
\*   crates/database/db/src/backup/car_export/compact.rs gather;
\*   crates/database/db/src/backup/car_import/restore.rs Restore::record,
\*     Restore::purge, Restore::created (the import of each file in order).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  \* "none": the contract's merge | "lastFileOnly": the newest file alone is
  \* read, as if it held every document | "firstFileOnly": the base alone is
  \* read, every later file's change lost.
  \* Which planted restore bug this run checks.
  RestoreBug,
  \* "none": an incremental names a purged document with PURGE | "omitPurge":
  \* the writer leaves the purge entry out, as if nothing changed.
  \* Which planted writer bug this run checks.
  WriteBug,
  \* The documents, by DocID order.
  Docs

\* The most files a run writes.
MAXFILES == 3

\* The document `d`'s head at the file in place `i`: one value per file, so a
\* document a later file changed differs from the base's entry. No head is 0
\* or the purge sentinel, so neither is taken for a head or NONE.
HeadAt(d, i) == 10 + d + 10 * i

\* No entry for a document: the chain's state stands.
NONE == 0

\* An entry naming an empty head set: the document is purged, the node does
\* not hold it after this file.
PURGE == 1

\* The state of a document the node does not hold.
ABSENT == 2

\* Every entry value a file may hold: no entry, a purge, or a head at a place.
ALLENTRIES == {NONE, PURGE} \cup {HeadAt(d, i) : d \in Docs, i \in 1..MAXFILES}

\* Every state a document may have on the node: absent, or a head at a place.
ALLSTATES == {ABSENT} \cup {HeadAt(d, i) : d \in Docs, i \in 1..MAXFILES}

\* The highest place in `places`, a nonempty subset of `1..n`. Spelled here
\* because `Max` is `FiniteSets`'s over naturals and the places are sets of
\* them.
Highest(places) ==
  CHOOSE n \in places : \A other \in places : n >= other

VARIABLES
  files,    \* the list, in the order it is read: each a function Docs -> entry
  source,   \* the node's independent state, Docs -> (head | ABSENT)
  parsed,   \* the entries the merge has read, files in order
  restored, \* the document state the restore yielded: Docs -> (head | ABSENT)
  phase,    \* "writing" the list grows, "restoring" it is read, "done"
  ready     \* whether the writing has stopped and the restore may begin

\* A file in place `i` names each document as the node has it there, purges
\* one it no longer holds, or leaves it out (NONE).
FileOK(i, file) ==
  \A d \in Docs : file[d] \in {HeadAt(d, i), PURGE, NONE}

\* The full backup names every document, as the node has it at the base.
Full(file) ==
  \A d \in Docs : file[d] = HeadAt(d, 1)

\* The state a document has after the writer's choice at file `i`: choice 1
\* means a new head at this place, 2 means purged, 0 means unchanged.
NextState(d, i, prev, choice) ==
  CASE choice = 1 -> HeadAt(d, i)
    [] choice = 2 /\ prev # ABSENT -> ABSENT
    [] OTHER -> prev

\* The entry a correct writer puts for `choice` at file `i`, and the entry
\* the omitPurge bug writes when the document is purged: nothing, as if the
\* document were unchanged.
EntryFor(i, d, prev, choice) ==
  CASE choice = 1 -> HeadAt(d, i)
    [] choice = 2 /\ prev # ABSENT ->
         IF WriteBug = "omitPurge" THEN NONE ELSE PURGE
    [] OTHER -> NONE

\* The restore's last naming entry for `d`: the last file whose entry is not
\* NONE. An empty head list (PURGE) is a naming entry too.
LastEntry(d) ==
  LET naming == {i \in 1..Len(files) : files[i][d] # NONE}
  IN IF naming = {} THEN NONE ELSE files[Highest(naming)][d]

\* What an entry says the document's state is: a head is that head, while a
\* purge or no entry means the document is absent.
EntryState(entry) ==
  CASE entry = PURGE -> ABSENT
    [] entry = NONE -> ABSENT
    [] OTHER -> entry

\* What the merge yields for the document `d`, as this run's restore reads it.
Restored(d) ==
  CASE RestoreBug = "none" -> EntryState(LastEntry(d))
    [] RestoreBug = "lastFileOnly" -> EntryState(files[Len(files)][d])
    [] RestoreBug = "firstFileOnly" -> EntryState(files[1][d])

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ Len(files) <= MAXFILES
  /\ \A i \in 1..Len(files) : FileOK(i, files[i])
  /\ source \in [Docs -> ALLSTATES]
  /\ parsed \in BOOLEAN
  /\ restored \in [Docs -> ALLSTATES]
  /\ phase \in {"writing", "restoring", "done"}
  /\ ready \in BOOLEAN

vars == <<files, source, parsed, restored, phase, ready>>

Init ==
  /\ files = <<>>
  /\ source = [d \in Docs |-> ABSENT]
  /\ parsed = FALSE
  /\ restored = [d \in Docs |-> ABSENT]
  /\ phase = "writing"
  /\ ready = FALSE

\* A file is written in the next place, with the source state after its
\* changes. The first must name every document as a new head (the full base);
\* a later one may change, purge or leave every document as it was. `choice`
\* picks, per document, a new head (1), a purge (2), or no change (0).
Write(choice) ==
  /\ phase = "writing"
  /\ Len(files) < MAXFILES
  /\ choice \in [Docs -> {0, 1, 2}]
  /\ LET i == Len(files) + 1
         next == [d \in Docs |-> NextState(d, i, source[d], choice[d])]
         file == [d \in Docs |-> IF i = 1 THEN HeadAt(d, 1)
                                  ELSE EntryFor(i, d, source[d], choice[d])]
     IN  /\ i = 1 => (\A d \in Docs : choice[d] = 1)
         /\ FileOK(i, file)
         /\ (i = 1 => Full(file))
         /\ files' = Append(files, file)
         /\ source' = next
  /\ UNCHANGED <<parsed, restored, phase, ready>>

\* The writing stops; the independent source state is what the restore is
\* checked against, however the files were written.
Ready ==
  /\ phase = "writing"
  /\ Len(files) >= 1
  /\ ready' = TRUE
  /\ phase' = "restoring"
  /\ UNCHANGED <<files, source, parsed, restored>>

\* The restore reads the chain: every document is the last entry for it.
Restore ==
  /\ phase = "restoring"
  /\ restored' = [d \in Docs |-> Restored(d)]
  /\ parsed' = TRUE
  /\ phase' = "done"
  /\ UNCHANGED <<files, source, ready>>

Done == phase = "done" /\ UNCHANGED vars

Next ==
  \/ \E choice \in [Docs -> {0, 1, 2}] : Write(choice)
  \/ Ready
  \/ Restore
  \/ Done

Spec == Init /\ [][Next]_vars

\* The restore gives back exactly the node's documents: every one it holds,
\* with its head, and none it does not. An unchanged document is the chain's,
\* read from an earlier file; a purged document is absent because the chain's
\* last entry for it is PURGE.
INV_RestoredIsState ==
  parsed => \A d \in Docs : restored[d] = source[d]

\* A file that names a document names it with a head for this file, a purge
\* entry, or no entry: no head is invented.
INV_NoInventedHead ==
  \A i \in 1..Len(files) :
    /\ \A d \in Docs : files[i][d] \in {HeadAt(d, i), PURGE, NONE}

====
