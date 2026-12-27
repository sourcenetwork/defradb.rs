------------------------------ MODULE PieceCut ------------------------------
\* The story, in plain words.
\*
\* Who acts: a writer that stores a large value, and a machine that may stop.
\*
\* The value was cut into pieces, and a list names the pieces in order. Every
\* commit waits for the disk, so the writer puts several pieces in one commit.
\* It fills a commit up to a limit, so no transaction holds a whole huge value.
\* The list goes with the last pieces. The machine may stop between two commits.
\*
\* What must never happen: a stored list names a piece that is not stored, so a
\* document points at a value nobody can read (ListNamesStoredPieces); a commit
\* carries more than the limit (CommitIsBounded); the writer waits for the disk
\* once for every piece although they fit together (FewCommits).
\*
\* Code it models: crates/engine/storage/src/stores/piece_store.rs
\* PieceStore::write_cut (the batches and the list in the last one), PutCut (one
\* commit); crates/database/db/src/write/blob_writer.rs BlobWriter::store_closed
\* (batches written before the list is known) and BlobWriter::end (the list and
\* the last pieces). An upload in parts stores what closed after every part, so
\* it makes more commits than FewCommits allows, and holds less in memory.
EXTENDS Naturals

\* The guards. Each RED configuration turns one off.
CONSTANTS
  ListLast,   \* the list is stored with the last pieces, not with the first
  Bounded,    \* a commit takes no more pieces than fit
  Batched     \* a commit takes every piece that fits, not one

\* How many pieces the value has, and how many fit in one commit.
PIECES == 5
FIT == 2

VARIABLES
  stored,   \* how many of the pieces are stored, always the first ones
  list,     \* whether the list is stored
  commits,  \* how many commits the writer made
  largest,  \* the most pieces one commit carried
  running   \* the machine has not stopped

\* Every variable.
vars == <<stored, list, commits, largest, running>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ stored \in 0..PIECES
  /\ list \in BOOLEAN
  /\ commits \in 0..PIECES
  /\ largest \in 0..PIECES
  /\ running \in BOOLEAN

\* Nothing is stored and the machine runs.
Init == stored = 0 /\ list = FALSE /\ commits = 0 /\ largest = 0 /\ running = TRUE

\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b

\* How many pieces the next commit takes.
Take == LET left == PIECES - stored
        IN IF ~Bounded THEN left ELSE IF Batched THEN Min(left, FIT) ELSE 1

\* One commit: its pieces land together, and the list with the last of them.
\* With the bug planted the list lands with the first ones.
Commit ==
  /\ running /\ stored < PIECES
  /\ stored' = stored + Take
  /\ list' = IF ListLast THEN stored' = PIECES ELSE TRUE
  /\ commits' = commits + 1
  /\ largest' = IF Take > largest THEN Take ELSE largest
  /\ UNCHANGED running

\* The machine stops, and what was committed stays.
Stop == running /\ running' = FALSE /\ UNCHANGED <<stored, list, commits, largest>>

\* One step is one of these.
Next == Commit \/ Stop

\* The run starts at Init and takes such steps.
Spec == Init /\ [][Next]_vars

\* A stored list names only stored pieces, whenever the machine stopped.
ListNamesStoredPieces == list => stored = PIECES

\* No commit carries more pieces than fit.
CommitIsBounded == largest <= FIT

\* A stored value took no more commits than full ones and a last one need.
FewCommits == list => commits <= (PIECES + FIT - 1) \div FIT
=============================================================================
