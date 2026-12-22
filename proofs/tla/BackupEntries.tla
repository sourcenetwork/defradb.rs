---- MODULE BackupEntries ----
\* The story, in plain words.
\*
\* A chain is a full backup and the incrementals taken after it. A file holds
\* a document entry only for the documents it changed: the full backup names
\* every document the node had, an incremental names only the documents whose
\* heads differ from the chain's (a new document included), and no entry at
\* all for a document the chain already holds as the node has it. A document
\* the node has purged since the chain's last entry is named with an empty
\* head set (PURGE), a headless entry.
\*
\* Restore is add-only (#4493): importing a file adds what its live entries
\* name and never deletes. A live head entry sets the target's head for that
\* document; a PURGE or an omitted entry (NONE) changes nothing. A target
\* that holds a document, with a local update, keeps it when a later file
\* names the document with no heads; a target that does not hold the document
\* stays without it.
\*
\* What must never happen: a restore gives a document another head than its
\* last live entry along the files (INV_RestoredIsLiveEntries); a headless
\* entry deletes a local update a later file does not replace
\* (INV_LocalUpdateKept); or a head is invented (INV_NoInventedHead).
\*
\* An incremental's size follows the change only because unchanged documents
\* carry no entry, so a restore that read the newest file alone would drop
\* every document the last incremental did not touch: Red_LastFileOnly is that
\* bug. A restore that read the base alone would give back every changed
\* document as it was when the chain began: Red_FirstFileOnly is that one.
\* A restore that lets a PURGE entry delete the target's document, as the
\* pre-add-only restore did, loses a local update no later live entry
\* replaces: Red_DeletesOnPurge is that bug.
\*
\* The source state is independent of the files: it is what the node holds at
\* the point a file is written. A file's entry for a document is one of:
\*   - a head value HeadAt(d, i): the document changed at file i and now has
\*     that head (one value per file, so a later change is distinguishable);
\*   - PURGE: the document was held before and the node no longer holds it
\*     (an entry naming an empty head set, as the Rust export writes);
\*   - NONE: no entry for this document, so the chain's earlier state stands.
\*
\* A restore imports the files in order into a target that may hold local
\* updates between imports. Each live entry sets the target's head for that
\* document; PURGE and NONE leave the target as it is. A local update sets
\* the target's head to LocalHead(d), a value no file names; it survives unless a
\* later live entry replaces it, and survives every PURGE and NONE after it.
\*
\* What is abstracted: the DocID order and the cursors, the exact blocks of a
\* head, and the walk that decides what a changed document carries (that is
\* BackupIncremental). The files are complete here, so the restore folds over
\* their functions; a file writes its chunk documents before the others,
\* which does not change the add-only rule per document. Left out:
\* collections, the prelude, and the trailer.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/chain.rs Merge, ChainView, check;
\*   crates/database/db/src/backup/car_export/run.rs write_documents,
\*     write_collections (empty-head entries for purged documents);
\*   crates/database/db/src/backup/car_export/compact.rs gather;
\*   crates/database/db/src/backup/car_import/restore.rs Restore::record,
\*     Restore::created (the import of each file in order; a headless entry is
\*     skipped).

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  \* "none": the contract's add-only restore | "lastFileOnly": the newest file
  \* alone is applied, as if it held every document | "firstFileOnly": the
  \* base alone is applied, every later file's change lost | "deleteOnPurge":
  \* a headless entry deletes the target's document, as the pre-add-only
  \* restore did. Which planted restore bug this run checks.
  RestoreBug,
  \* The documents, by DocID order.
  Docs

\* The most files a run writes.
MAXFILES == 3

\* The document `d`'s head at the file in place `i`: one value per file, so a
\* document a later file changed differs from the base's entry. No head is 0
\* or the purge sentinel, so neither is taken for a head or NONE.
HeadAt(d, i) == 10 + d + 10 * i

\* A head the target holds from a local update, which no file names.
LocalHead(d) == 100 + d

\* No entry for a document: the chain's state stands.
NONE == 0

\* An entry naming an empty head set: the document is purged on the node the
\* file was taken from. An add-only restore skips it.
PURGE == 1

\* The state of a document the node does not hold.
ABSENT == 2

\* Every entry value a file may hold: no entry, a purge, or a head at a place.
ALLENTRIES == {NONE, PURGE} \cup {HeadAt(d, i) : d \in Docs, i \in 1..MAXFILES}

\* Every state a document may have on the target: absent, a local head, or a
\* head at a place.
ALLSTATES == {ABSENT} \cup {LocalHead(d) : d \in Docs}
  \cup {HeadAt(d, i) : d \in Docs, i \in 1..MAXFILES}

\* The highest place in `places`, a nonempty subset of `1..n`. Spelled here
\* because `Max` is `FiniteSets`'s over naturals and the places are sets of
\* them.
Highest(places) ==
  CHOOSE n \in places : \A other \in places : n >= other

VARIABLES
  files,     \* the list, in the order it is read: each a function Docs -> entry
  source,    \* the node's independent state, Docs -> (head | ABSENT)
  target,    \* the importing node's state, Docs -> (head | ABSENT | LocalHead)
  localAt,   \* per document, the place after which a local update wrote it (0: none)
  imported,  \* how many files of the chain the target has imported
  phase      \* "writing" the list grows, "restoring" it is read, "done"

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

\* The entry the correct writer puts for `choice` at file `i`.
EntryFor(i, d, prev, choice) ==
  CASE choice = 1 -> HeadAt(d, i)
    [] choice = 2 /\ prev # ABSENT -> PURGE
    [] OTHER -> NONE

\* Whether a file's entry for a document is a live head.
IsLive(entry) == entry # NONE /\ entry # PURGE

\* The places in `1..Len(files)` where the file's entry for `d` is live.
LivePlaces(d) == {i \in 1..Len(files) : IsLive(files[i][d])}

\* The last live entry for `d` along the whole chain, NONE if none. A purge
\* or an omitted entry is not live and replaces nothing.
LastLive(d) ==
  LET live == LivePlaces(d)
  IN IF live = {} THEN NONE ELSE files[Highest(live)][d]

\* Whether the restore applies file `i`'s entry at all, as opposed to only
\* the newest or the base alone in the planted bugs.
AppliesFile(i) ==
  CASE RestoreBug = "lastFileOnly" -> i = Len(files)
    [] RestoreBug = "firstFileOnly" -> i = 1
    [] OTHER -> TRUE

\* What applying file `i` does to the target's state for `d`: a live entry
\* sets that head, a purge or an omission leaves the target as it is. The
\* deleteOnPurge bug lets a headless entry delete the target's document.
Applied(current, d, i) ==
  CASE IsLive(files[i][d]) -> files[i][d]
    [] files[i][d] = PURGE /\ RestoreBug = "deleteOnPurge" -> ABSENT
    [] OTHER -> current

\* The state a target without a local update ends in: the last live entry for
\* `d` along the files, or ABSENT when no file names a live head.
ExpectedState(d) ==
  LET live == LivePlaces(d)
  IN IF live = {} THEN ABSENT ELSE files[Highest(live)][d]

\* Whether a file place is strictly after the place a local update wrote `d`
\* at, for a document with a local update.
AfterLocal(d, i) == localAt[d] > 0 /\ i > localAt[d]

\* Whether any live entry for `d` comes after its local update.
LaterLive(d) == \E i \in 1..Len(files) : AfterLocal(d, i) /\ IsLive(files[i][d])

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ Len(files) <= MAXFILES
  /\ \A i \in 1..Len(files) : FileOK(i, files[i])
  /\ source \in [Docs -> ALLSTATES]
  /\ target \in [Docs -> ALLSTATES]
  /\ localAt \in [Docs -> 0..MAXFILES]
  /\ imported \in 0..MAXFILES
  /\ phase \in {"writing", "restoring", "done"}

vars == <<files, source, target, localAt, imported, phase>>

Init ==
  /\ files = <<>>
  /\ source = [d \in Docs |-> ABSENT]
  /\ target = [d \in Docs |-> ABSENT]
  /\ localAt = [d \in Docs |-> 0]
  /\ imported = 0
  /\ phase = "writing"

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
  /\ UNCHANGED <<target, localAt, imported, phase>>

\* The writing stops and restoring starts, with the chain's files held.
Ready ==
  /\ phase = "writing"
  /\ Len(files) >= 1
  /\ phase' = "restoring"
  /\ UNCHANGED <<files, source, target, localAt, imported>>

\* The target imports the next file of the chain in order, add-only: each
\* live entry sets that head, while a purge or an omitted entry leaves the
\* target as it is.
ImportNext ==
  /\ phase = "restoring"
  /\ imported < Len(files)
  /\ LET i == imported + 1
     IN  /\ target' = [d \in Docs |->
                        IF AppliesFile(i) THEN Applied(target[d], d, i) ELSE target[d]]
         /\ imported' = i
         /\ UNCHANGED <<files, source, localAt, phase>>

\* The target updates a document locally between imports: its head becomes
\* LocalHead(d), which no file names.
LocalUpdate(d) ==
  /\ phase = "restoring"
  /\ imported >= 1
  /\ localAt[d] = 0
  /\ target' = [target EXCEPT ![d] = LocalHead(d)]
  /\ localAt' = [localAt EXCEPT ![d] = imported]
  /\ UNCHANGED <<files, source, imported, phase>>

\* The restoring stops once every file was imported.
Finish ==
  /\ phase = "restoring"
  /\ imported = Len(files)
  /\ phase' = "done"
  /\ UNCHANGED <<files, source, target, localAt, imported>>

Done == phase = "done" /\ UNCHANGED vars

Next ==
  \/ \E choice \in [Docs -> {0, 1, 2}] : Write(choice)
  \/ Ready
  \/ ImportNext
  \/ \E d \in Docs : LocalUpdate(d)
  \/ Finish
  \/ Done

Spec == Init /\ [][Next]_vars

\* On a target the chain created from empty, without a local update, every
\* document ends at its last live entry along the files, or absent when no
\* file names it with a live head. A purge entry is not live and supersedes
\* nothing; a lastFileOnly or firstFileOnly restore reads the wrong entry.
INV_RestoredIsLiveEntries ==
  phase = "done" =>
    \A d \in Docs :
      localAt[d] = 0 => target[d] = ExpectedState(d)

\* A local update no later live entry replaces survives the rest of the
\* chain, headless entries included: a purge entry deletes nothing on the
\* target. The deleteOnPurge restore loses it.
INV_LocalUpdateKept ==
  phase = "done" =>
    \A d \in Docs :
      localAt[d] > 0 /\ ~LaterLive(d) => target[d] = LocalHead(d)

\* A file that names a document names it with a head for this file, a purge
\* entry, or no entry: no head is invented.
INV_NoInventedHead ==
  \A i \in 1..Len(files) :
    \A d \in Docs : files[i][d] \in {HeadAt(d, i), PURGE, NONE}


====
