---- MODULE BackupEntries ----
\* The story, in plain words.
\*
\* A chain is a full backup and the incrementals taken after it. A file holds
\* a document entry only for the documents it changed: the full backup names
\* every document the node had, an incremental names only the documents whose
\* heads differ from the chain's (a new document included), and no entry at
\* all for a document the chain already holds as the node has it. So a
\* document's state after the chain is the last entry for it along the files,
\* in order - not the last file's entry, which names only what that one file
\* changed, and not the first's, which names only what the node held when the
\* chain began.
\*
\* What must never happen: a restore that yields a document the node does not
\* hold, or misses one it does - INV_RestoredIsState. An incremental's size
\* follows the change only because unchanged documents carry no entry, so a
\* restore that read the newest file alone would drop every document the
\* last incremental did not touch: Red_LastFileOnly is that bug. A restore
\* that read the base alone would give back every changed document as it was
\* when the chain began: Red_FirstFileOnly is that one, and it is why a
\* document's heads must be distinct from one file to the next for the model
\* to tell the two reads apart at all.
\*
\* Files in this model: each is a function from documents to an entry, a head
\* value or `none` for "no entry". A document's head at file `i` is `Head(d,
\* i)`, one value per file, so a document a later file changed holds a head
\* no earlier file named. A file may name a document only as the node has it
\* at that point - a backup never invents a head - and the node's state after
\* the chain is each document's head at the last file that named it. The full
\* backup must name every document; a later file may name any subset, a
\* document it leaves as the chain has it passed over.
\*
\* The restore merge: one cursor a file, each in DocID order; the smallest
\* DocID the cursors hold is taken, every cursor holding it yields its entry,
\* and the last file's is the document's state. A document no file names is
\* not in the chain. The model's restore is that merge, spelled over the
\* files' functions rather than cursors, since the files are complete here.
\*
\* What is abstracted: the DocID order and the cursors, and the blocks, their
\* CIDs and the walk that decides what a changed document carries (that is
\* BackupIncremental). The files are complete here, so the merge is spelled
\* over their functions; a file writes its chunk documents before the others,
\* so the export reads a file's parts apart and each part is DocID-ordered.
\* Left out: collections, the prelude, and the trailer.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/chain.rs Merge, ChainView, check;
\*   crates/database/db/src/backup/car_export/run.rs write_documents,
\*     write_collections;
\*   crates/database/db/src/backup/car_export/compact.rs gather;
\*   crates/database/db/src/backup/car_import/restore.rs Restore::record,
\*     Restore::created (the import of each file in order).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  \* "none": the contract's merge | "lastFileOnly": the newest file alone is
  \* read, as if it held every document | "firstFileOnly": the base alone is
  \* read, every later file's change lost.
  \* Which planted bug this run checks.
  RestoreBug,
  \* The documents, by DocID order.
  Docs

\* The most files a run writes.
MAXFILES == 3

\* The document `d`'s head at the file in place `i`: one value per file, so a
\* document a later file changed differs from the base's entry. No head is 0,
\* so none is taken for NONE.
HeadAt(d, i) == d + 10 * i

\* No entry for a document: the chain's state stands.
NONE == 0

\* Every value a file may hold: no entry, or a document's head at a place.
ALLHEADS == {NONE} \cup {HeadAt(d, i) : d \in Docs, i \in 1..MAXFILES}

\* The highest place in `places`, a nonempty subset of `1..n`. Spelled here
\* because `Max` is `FiniteSets`'s over naturals and the places are sets of
\* them.
Highest(places) ==
  CHOOSE n \in places : \A other \in places : n >= other

VARIABLES
  files,    \* the list, in the order it is read: each a function Docs -> head
  parsed,   \* the entries the merge has read, files in order
  restored, \* the document state the restore yielded: Docs -> (head | absent)
  phase,    \* "writing" the list grows, "restoring" it is read, "done"
  ready     \* whether every document is the chain's as the last file names it

\* The node's state after the chain: each document's head at the last file
\* naming it, the base's when no later one does.
state ==
  LET last(d) ==
        LET naming == {i \in 1..Len(files) : files[i][d] # NONE}
        IN IF naming = {} THEN 1 ELSE Highest(naming)
  IN [d \in Docs |-> HeadAt(d, last(d))]

\* A file in place `i` names each document either as the node has it there or
\* not at all.
FileOK(i, file) ==
  \A d \in Docs : file[d] \in {HeadAt(d, i), NONE}

\* The full backup names every document, as the node has it at the base.
Full(file) ==
  \A d \in Docs : file[d] = HeadAt(d, 1)

\* Whether the chain holds every document as the node has it now.
Covered(list) ==
  LET last(d) ==
        LET naming == {i \in 1..Len(list) : list[i][d] # NONE}
        IN IF naming = {} THEN 1 ELSE Highest(naming)
  IN \A d \in Docs : list[last(d)][d] = HeadAt(d, last(d))

\* The restore's entry for `d`: the last file that names it.
LastEntry(d) ==
  LET naming == {i \in 1..Len(files) : files[i][d] # NONE}
  IN IF naming = {} THEN NONE ELSE files[Highest(naming)][d]

\* What the merge yields for the document `d`, as this run's restore reads it.
Restored(d) ==
  CASE RestoreBug = "none" -> LastEntry(d)
    [] RestoreBug = "lastFileOnly" -> files[Len(files)][d]
    [] RestoreBug = "firstFileOnly" -> files[1][d]

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ Len(files) <= MAXFILES
  /\ \A i \in 1..Len(files) : FileOK(i, files[i])
  /\ parsed \in BOOLEAN
  /\ restored \in [Docs -> ALLHEADS]
  /\ phase \in {"writing", "restoring", "done"}
  /\ ready \in BOOLEAN

vars == <<files, parsed, restored, phase, ready>>

Init ==
  /\ files = <<>>
  /\ parsed = FALSE
  /\ restored = [d \in Docs |-> NONE]
  /\ phase = "writing"
  /\ ready = FALSE

\* A file is written in the next place: the first must name every document, a
\* later one any subset. The model covers the files a careless writer could
\* make, not only the sparse ones a careful writer makes.
Write(file) ==
  /\ phase = "writing"
  /\ Len(files) < MAXFILES
  /\ FileOK(Len(files) + 1, file)
  /\ (Len(files) = 0 => Full(file))
  /\ files' = Append(files, file)
  /\ UNCHANGED <<parsed, restored, phase, ready>>

\* The writing stops, a list that holds every document as the node has it.
Ready ==
  /\ phase = "writing"
  /\ Len(files) >= 1
  /\ Covered(files)
  /\ ready' = TRUE
  /\ phase' = "restoring"
  /\ UNCHANGED <<files, parsed, restored>>

\* The restore reads the chain: every document is the last entry for it.
Restore ==
  /\ phase = "restoring"
  /\ restored' = [d \in Docs |-> Restored(d)]
  /\ parsed' = TRUE
  /\ phase' = "done"
  /\ UNCHANGED <<files, ready>>

Done == phase = "done" /\ UNCHANGED vars

Next ==
  \/ \E file \in [Docs -> ALLHEADS] : Write(file)
  \/ Ready
  \/ Restore
  \/ Done

Spec == Init /\ [][Next]_vars

\* The restore gives back exactly the node's documents: every one it holds,
\* and none it does not. An unchanged document is the chain's, read from an
\* earlier file.
INV_RestoredIsState ==
  parsed => \A d \in Docs : restored[d] = state[d]

\* A file that names a document names it as the node has it: no head is
\* invented.
INV_NoInventedHead ==
  \A i \in 1..Len(files) :
    /\ \A d \in Docs : files[i][d] \in {HeadAt(d, i), NONE}

====
