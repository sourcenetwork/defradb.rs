--------------------------- MODULE PieceReadAhead ---------------------------
\* The story, in plain words.
\*
\* Who acts: a program that reads a large value piece by piece and may jump to
\* another place in it, and the network, which brings pieces or fails to.
\*
\* After every read the reader asks for the next few pieces, so they are here
\* by the time the program wants them. The pieces it asked for are its window.
\* A jump far away makes the window useless, so the reader drops it. A jump
\* into the window keeps it, because those pieces are still wanted.
\*
\* What must never happen: pieces keep coming for a place the program left
\* (NothingLeftBehind); the reader asks again for a piece that is on its way
\* (NothingAskedTwice); more pieces are on their way than the reader may ask
\* for (AheadIsBounded); the reader stops looking ahead while it reads on
\* (WindowReachesAhead); a piece of the window was forgotten, neither here, nor
\* coming, nor known to have failed (WindowIsCovered); a request for part of the
\* value brings pieces past that part (NothingPastTheRange).
\*
\* Code it models: crates/database/db/src/read/blob_seek.rs
\* BlobSeekReader::{read, seek, fetch_ahead, with_read_ahead_until} and
\* Window::{follows, advance}. An HTTP answer reads through the same reader,
\* crates/surfaces/http/src/handlers/blob_read.rs body_of.
\* The code asks in groups of four pieces, and a group ends with its last
\* piece; here a group is one piece. How one fetch runs is PieceFetch.tla.
EXTENDS Integers, FiniteSets

\* The guards. Each RED configuration turns one off.
CONSTANTS
  DropOnSeek,     \* a jump out of the window drops what is on its way
  RememberAsked,  \* a read asks only for pieces past the window's end
  KeepAhead,      \* every read moves the window on, not only one that left it
  StopAtRange     \* the reader asks for nothing past the range it was given

\* The last piece of the range the reader was given: the value's last piece for
\* a program that reads the whole value, an earlier one for a range request.
CONSTANT RangeEnd

\* How many pieces the value has, and how many the reader looks ahead.
PIECES == 6
AHEAD == 2

VARIABLES
  at,       \* the piece the next read takes; PIECES + 1 is the end
  lo,       \* the first piece of the window
  hi,       \* the last piece of the window; below lo when it is empty
  coming,   \* the pieces asked for ahead that are on their way
  failed,   \* the pieces asked for ahead that nobody brought
  local,    \* the pieces that are here
  twice     \* a piece on its way was asked for again

\* Every variable.
vars == <<at, lo, hi, coming, failed, local, twice>>

\* The pieces of the value.
Places == 1..PIECES

\* Every variable holds what its comment says.
TypeOK ==
  /\ at \in 1..(PIECES + 1)
  /\ lo \in 1..(PIECES + 1)
  /\ hi \in 0..PIECES
  /\ coming \subseteq Places
  /\ failed \subseteq Places
  /\ local \subseteq Places
  /\ twice \in BOOLEAN

\* The reader stands at the start, has asked for nothing, and no piece is here.
Init ==
  /\ at = 1 /\ lo = 1 /\ hi = 0
  /\ coming = {} /\ failed = {} /\ local = {}
  /\ twice = FALSE

\* The smaller and the larger of two numbers.
Min(a, b) == IF a < b THEN a ELSE b
Max(a, b) == IF a > b THEN a ELSE b

\* The read of piece `at` left the window: the piece after it is before the
\* window, or past the first piece behind it.
Left == at + 1 < lo \/ at + 1 > hi + 1

\* The last piece the reader may ask for ahead.
Last == IF StopAtRange THEN RangeEnd ELSE PIECES

\* The last piece the window should reach after this read.
Top == Min(at + AHEAD, Last)

\* What stays on its way after this read: nothing if the reader left the
\* window, and otherwise the pieces after the one just read.
Kept == IF Left THEN {} ELSE {p \in coming : p > at}

\* The first piece this read may ask for: the one after the piece read when
\* the window is new, and the one after the window's end otherwise.
From == IF Left \/ ~RememberAsked THEN at + 1 ELSE hi + 1

\* The pieces this read asks for: those not here yet, up to the top.
Fresh ==
  IF Left \/ KeepAhead THEN {p \in From..Top : p \notin local \cup {at}} ELSE {}

\* The program reads the next piece. The read brings that piece itself if it is
\* missing, so it never waits for the pieces ahead.
Read ==
  /\ at <= PIECES
  /\ local' = local \cup {at}
  /\ twice' = (twice \/ Fresh \cap Kept /= {})
  /\ coming' = Kept \cup Fresh
  /\ failed' = failed \ Fresh
  /\ lo' = at + 1
  /\ hi' = IF Left THEN Max(Top, at)
           ELSE IF KeepAhead THEN Max(hi, Top) ELSE hi
  /\ at' = at + 1

\* The program jumps to piece `p`. Inside the window, or in the piece before
\* it, the window stays. Anywhere else it is dropped.
Seek(p) ==
  /\ at' = p
  /\ IF (p + 1 >= lo /\ p <= hi) \/ ~DropOnSeek
       THEN UNCHANGED <<lo, hi, coming>>
       ELSE lo' = 1 /\ hi' = 0 /\ coming' = {}
  /\ UNCHANGED <<failed, local, twice>>

\* A piece asked for ahead arrives and is stored.
Arrive(p) ==
  /\ p \in coming
  /\ coming' = coming \ {p}
  /\ local' = local \cup {p}
  /\ UNCHANGED <<at, lo, hi, failed, twice>>

\* Nobody brings a piece asked for ahead. The reader is not told: a read that
\* needs the piece asks for it itself.
Fail(p) ==
  /\ p \in coming
  /\ coming' = coming \ {p}
  /\ failed' = failed \cup {p}
  /\ UNCHANGED <<at, lo, hi, local, twice>>

\* One step of the program or the network.
Next ==
  \/ Read
  \/ \E p \in Places : Seek(p) \/ Arrive(p) \/ Fail(p)

\* Every run starts at Init and takes steps of Next.
Spec == Init /\ [][Next]_vars

\* While pieces are on their way, the reader stands in the window, right before
\* it, or right behind it.
NothingLeftBehind == coming /= {} => (lo - 1 <= at /\ at <= hi + 1)

\* No piece on its way is asked for a second time.
NothingAskedTwice == ~twice

\* No more pieces are on their way than the reader looks ahead.
AheadIsBounded == Cardinality(coming) <= AHEAD

\* After a read the window reaches as far ahead as it should, or to the end of
\* the range.
WindowReachesAhead == hi >= lo => hi >= Min(lo - 1 + AHEAD, RangeEnd)

\* No piece past the range is on its way.
NothingPastTheRange == \A p \in coming : p <= RangeEnd

\* Every piece of the window is here, on its way, or known to have failed.
WindowIsCovered == \A p \in lo..hi : p \in local \cup coming \cup failed
=============================================================================
