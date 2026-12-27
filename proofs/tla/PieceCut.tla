------------------------------ MODULE PieceCut ------------------------------
\* The story, in plain words.
\*
\* Who acts: a writer that stores a large value, and a machine that may stop.
\*
\* The value was cut into pieces, and a list names the pieces in order. Every
\* commit waits for the disk, so the writer puts several pieces in one commit.
\* It fills a commit up to a limit, so no transaction holds a whole huge value.
\* The list goes last: with the last pieces if it still fits, else in a commit
\* of its own. The machine may stop between two commits.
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
  Batched,    \* a commit takes every piece that fits, not one
  ListCounts  \* the list counts toward what fits in a commit, like a piece

\* The most pieces a value has. The list is as large as one piece.
PIECES == 5
\* How many pieces fit in one commit.
FIT == 2

VARIABLES
  pieces,   \* how many pieces this value has, chosen at the start
  stored,   \* how many of the pieces are stored, always the first ones
  list,     \* whether the list is stored
  commits,  \* how many commits the writer made
  largest,  \* the most one commit carried, the list counted as a piece
  running   \* the machine has not stopped

\* Every variable.
vars == <<pieces, stored, list, commits, largest, running>>

\* Every variable holds what its comment says.
TypeOK ==
  /\ pieces \in 1..PIECES
  /\ stored \in 0..pieces
  /\ list \in BOOLEAN
  /\ commits \in 0..(PIECES + 1)
  /\ largest \in 0..(PIECES + 1)
  /\ running \in BOOLEAN

\* The value has some pieces, nothing is stored and the machine runs.
Init ==
  /\ pieces \in 1..PIECES
  /\ stored = 0 /\ list = FALSE /\ commits = 0 /\ largest = 0 /\ running = TRUE

\* The smaller of two numbers.
Min(a, b) == IF a < b THEN a ELSE b

\* How many pieces the next commit takes: none when only the list is left.
Take == LET left == pieces - stored
        IN IF ~Bounded THEN left ELSE Min(left, IF Batched THEN FIT ELSE 1)

\* Whether the list lands in this commit: no piece is left after it, and the
\* list still fits beside its pieces. With the first bug planted the list lands
\* with the first pieces, with the last one it lands without being counted.
ListLands ==
  IF ~ListLast THEN TRUE
  ELSE stored + Take = pieces /\ (~ListCounts \/ ~Bounded \/ Take + 1 <= FIT)

\* How much this commit carries: its pieces, and one more for the list.
Load == Take + (IF ListLands /\ ~list THEN 1 ELSE 0)

\* One commit: what it carries lands together. There is one as long as a piece
\* or the list is not stored.
Commit ==
  /\ running /\ (stored < pieces \/ ~list)
  /\ stored' = stored + Take
  /\ list' = (list \/ ListLands)
  /\ commits' = commits + 1
  /\ largest' = IF Load > largest THEN Load ELSE largest
  /\ UNCHANGED <<pieces, running>>

\* The machine stops, and what was committed stays.
Stop == running /\ running' = FALSE /\ UNCHANGED <<pieces, stored, list, commits, largest>>

\* One step is one of these.
Next == Commit \/ Stop

\* The run starts at Init and takes such steps.
Spec == Init /\ [][Next]_vars

\* A stored list names only stored pieces, whenever the machine stopped.
ListNamesStoredPieces == list => stored = pieces

\* No commit carries more than fits, the list counted.
CommitIsBounded == largest <= FIT

\* A stored value took no more commits than its pieces and its list need when
\* each commit but the last is full.
FewCommits == list => commits <= (pieces + 1 + FIT - 1) \div FIT
=============================================================================
