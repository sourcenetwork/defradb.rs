---- MODULE PieceCutting ----
\* The story.
\*
\* A value arrives at a node in slices of whatever size the caller happens to
\* hold. One cutter takes them: it keeps the bytes of the piece it is building,
\* closes that piece where the bytes say, hands it on, and starts the next. A
\* piece with no boundary in its first maximum-size bytes closes there all the
\* same. The stream ends when the caller says so, and the last piece is short.
\*
\* Who acts: the writer, which feeds the slices and then ends the stream.
\*
\* What can happen: a slice carries a boundary in its middle, or several
\* boundaries, or none at all; a slice fills the piece past its maximum; the
\* stream ends one byte in; the same value arrives in two different splittings.
\*
\* What must never happen:
\*   - the pieces handed over rebuild other bytes than the value fed, or lose
\*     one (INV_PiecesCover, INV_DoneIsTheCut);
\*   - a slice moves a boundary, so one value fed in two splittings is cut two
\*     ways (INV_WrittenIsTheCut, INV_DoneIsTheCut: both name the cut the whole
\*     value alone decides);
\*   - a piece whose last byte has already arrived is still held back, so the
\*     caller is handed it only when the next slice happens to come
\*     (INV_NothingClosedWaits);
\*   - the cutter holds more bytes than the maximum size would cover it
\*     (INV_HoldsAtMostMax).
\*
\* The guards:
\*   - DrainAll: a slice closes every piece its bytes complete, not just the
\*     first;
\*   - ValueBounds: a boundary is a fact about the value's bytes, not about
\*     where a slice happens to end.
\*
\* Code it models:
\*   crates/foundation/pieces/src/cutter/mod.rs  PieceCutter::push (a slice's
\*     bytes in, every piece they close out), PieceCutter::finish (the short
\*     last piece), PieceCutter::scan (where the held bytes end a piece),
\*     PieceCutter::emit (one piece off the buffer, the rest kept)
\*   crates/foundation/pieces/src/writer.rs      PieceWriter::write (a slice
\*     fed to the cutter one maximum-size chunk at a time, each chunk's pieces
\*     to the sink before the next), PieceWriter::finish; `Write(d)`'s cut to
\*     the room the open piece has left models `push`'s inner take, and
\*     `\E d \in 1..ValueLen` ranges over any slicing, the writer's chunks too
\*
\* What the cut is, exactly — which gear hash, which mask, which level — is not
\* this model's: PieceList.lean takes the lengths, and
\* `crates/foundation/pieces/tests/crosscheck.rs` holds the crate's own cut to
\* the reference FastCDC's, byte for byte. Here the bytes are only the positions
\* they hold, and where a boundary falls is a fact about the value (`Bounds`),
\* never about the slicing.

EXTENDS Naturals, Sequences, FiniteSets

CONSTANTS
  ValueLen,   \* how many bytes the value has
  MinSize,    \* the smallest piece the cutter closes on a boundary
  MaxSize,    \* the largest piece it closes, boundary or no boundary
  Bounds,     \* the positions in the value where the bytes end a piece
  DrainAll,   \* TRUE: a slice closes every piece it completes (the guard)
  ValueBounds \* TRUE: a boundary is the value's, not the slice's (the guard)

\* The boundary positions are positions of the value.
ASSUME Bounds \subseteq 1..ValueLen
\* The sizes are in order.
ASSUME 1 <= MinSize /\ MinSize <= MaxSize /\ MaxSize <= ValueLen
\* The switches are yes-or-no.
ASSUME DrainAll \in BOOLEAN /\ ValueBounds \in BOOLEAN

\* Where a piece that began at `start` closes, with the bytes up to `upto` held:
\* past the minimum, and either on a boundary of the value or at the maximum
\* size. This is the cut's own rule, and it never looks at where a slice ends.
Closes(start, upto) ==
  {p \in 1..upto :
     start < p /\ p - start >= MinSize /\
       (p \in Bounds \/ p - start >= MaxSize)}

\* Where the cutter actually closes a piece: the cut's own rule, or — with the
\* guard off — wherever the slice happens to end.
Candidates(start, upto) ==
  IF ValueBounds THEN Closes(start, upto)
  ELSE {p \in 1..upto :
          start < p /\ p - start >= MinSize /\
            (p \in Bounds \/ p - start >= MaxSize \/ p = upto)}

\* The smallest number in a set of numbers.
MinOf(S) == CHOOSE m \in S : \A n \in S : m <= n

\* The cut the whole value alone decides, taken from `start`: the pieces closed
\* before the stream ends. Nothing here knows how the bytes were sliced.
RECURSIVE CutFrom(_)
CutFrom(start) ==
  LET cs == Closes(start, ValueLen) IN
    IF cs = {} THEN <<>> ELSE LET p == MinOf(cs) IN <<p - start>> \o CutFrom(p)

\* The cut of the whole value: the pieces the cutter closes, then the short last
\* one the end of the stream closes.
Cut == CutFrom(0)

\* The total length of a run of pieces.
RECURSIVE Sum(_)
Sum(s) == IF s = <<>> THEN 0 ELSE Head(s) + Sum(Tail(s))

\* Every piece a finished stream hands over: the cut, and the last piece if the
\* cut does not already reach the end.
Finished ==
  LET c == Cut IN
    IF Sum(c) = ValueLen THEN c ELSE Append(c, ValueLen - Sum(c))

\* Where the cutter is: how many bytes of the value it has taken, where the
\* piece it is building began, the pieces it has handed over, and whether the
\* stream has ended.
VARIABLES pos, start, pieces, finished

vars == <<pos, start, pieces, finished>>

\* At the start it holds nothing and has handed over nothing.
Init == /\ pos = 0
        /\ start = 0
        /\ pieces = <<>>
        /\ finished = FALSE

\* Close one piece, or every piece the held bytes close, depending on the guard.
\* `s` and `ps` come back as where the piece being built began and what has been
\* handed over.
RECURSIVE DrainAllWay(_, _, _)
DrainAllWay(upto, s, ps) ==
  LET cs == Candidates(s, upto) IN
    IF cs = {} THEN <<s, ps>>
    ELSE LET p == MinOf(cs) IN DrainAllWay(upto, p, Append(ps, p - s))

DrainOnce(upto, s, ps) ==
  LET cs == Candidates(s, upto) IN
    IF cs = {} THEN <<s, ps>>
    ELSE LET p == MinOf(cs) IN <<p, Append(ps, p - s)>>

Drain(upto, s, ps) ==
  IF DrainAll THEN DrainAllWay(upto, s, ps) ELSE DrainOnce(upto, s, ps)

\* A slice of `d` bytes arrives. As many of its bytes as the piece being built
\* has room for are taken — a caller's bytes past the maximum size come as
\* another slice, which the steps below cover — and then every piece they close
\* is handed over before the slice is done.
Write(d) == /\ ~finished
            /\ 1 <= d
            /\ pos + d <= ValueLen
            /\ LET room == MaxSize - (pos - start)
                   take == IF d <= room THEN d ELSE room IN
                 LET r == Drain(pos + take, start, pieces) IN
                   /\ pos' = pos + take
                   /\ start' = r[1]
                   /\ pieces' = r[2]
                   /\ UNCHANGED finished

\* The stream ends: the last piece is handed over, short as it is. A stream that
\* ended exactly on a piece closes nothing more — no piece of no bytes is a piece.
Finish == /\ ~finished
          /\ pos = ValueLen
          /\ pieces' = IF start = ValueLen THEN pieces
                       ELSE Append(pieces, ValueLen - start)
          /\ start' = ValueLen
          /\ finished' = TRUE
          /\ UNCHANGED pos

\* One step: a slice of bytes, or the end of the stream.
Next == \/ \E d \in 1..ValueLen : Write(d)
        \/ Finish

Spec == Init /\ [][Next]_vars

\* Promise: no byte is in two pieces and none is lost — what the cutter has
\* handed over, plus what it still holds, is exactly the bytes it has taken.
INV_PiecesCover == Sum(pieces) = start /\ pos <= ValueLen

\* Promise: a piece whose last byte has already arrived is not still held back.
INV_NothingClosedWaits == Closes(start, pos) = {}

\* Promise: the cutter never holds more bytes than a maximum-size piece.
INV_HoldsAtMostMax == pos - start <= MaxSize

\* Promise: once every byte has arrived, the pieces handed over are the cut of
\* the whole value, however the slices fell.
INV_WrittenIsTheCut == (pos = ValueLen /\ ~finished) => pieces = Cut

\* Promise: once the stream has ended, the pieces rebuild the value and are its
\* cut, however the slices fell.
INV_DoneIsTheCut == finished => pieces = Finished /\ Sum(pieces) = ValueLen

====
