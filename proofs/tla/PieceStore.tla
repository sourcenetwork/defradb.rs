---------------------------- MODULE PieceStore ----------------------------
\* The story, in plain words.
\*
\* Who acts: the piece store over regolith (`PieceStore` in
\* crates/engine/storage/src/stores/piece_store.rs), its writer and its readers.
\*
\* What can happen: a small piece is put as one stored value under its piece key,
\* and a larger one as a header under that key and one stored value a part
\* (`PutPiece::run`). A piece past the longest piece is refused at the put
\* (`PieceStore::put`, `PieceStore::put_verified`). Anything else may also write
\* under a piece key: a
\* restore from a damaged backup, a test, a bug. A reader asks for the whole
\* piece (`PieceStore::get`) or for a window of it (`PieceStore::read_range`),
\* and either may read the same store state.
\*
\* What must never happen: a read of a piece stored whole returns bytes that are
\* not that piece (WholeReadIsThePiece); a read that holds every part of a split
\* piece returns bytes that are not it (SplitReadIsThePiece); a window covering
\* a split piece returns bytes that are not it (WholeWindowIsThePiece); a window
\* returns bytes out of a part whose stored length its header does not name
\* (WindowChecksPartLen); a put into a store holding none of the piece, or past
\* the longest piece, that handed back a hash names a piece no read returns
\* (APutIsReadable); a second put of a piece the node holds writes anything
\* (RePutWritesNothing); a re-put of a split piece whose stored parts were
\* damaged repairs that damage, so a read of it returns bytes that are not it
\* (RePutDamagedIsRefused); a re-put of a split piece with a part missing leaves
\* the part missing (RePutRebuildsMissing); a put of a split piece leaves a
\* header naming a part the store does not hold (PutWritesThePieceWhole).
\*
\* What this model trusts. A piece is named by the hash of its bytes, so bytes
\* under one part key cannot be checked until every part of the piece is in
\* hand: a window over a part trusts that part's length and nothing else, and
\* only a read that holds the whole piece checks the name. Nothing deletes a
\* piece here: reclamation is a later requirement (defra.piece.gc), so a key
\* that is written stays written and a part is missing only when a put never
\* wrote it or a restore from a damaged backup lost it. A piece's bytes are
\* tokens here rather than values, because each property is about which bytes
\* are served and not which values they are. A read is one snapshot, so two
\* reads of one state see the same store.
EXTENDS Naturals

\* The guards. Each RED configuration turns one off.
CONSTANTS
  VerifyWholeRead, \* a read of a piece stored whole checks it against its name
  VerifyPartsRead, \* a read holding every part of a split piece checks the piece against its name
  CheckPartLen,    \* a part is read only when it is the length its header names
  RefuseTooBig,    \* a piece past the longest piece is refused at the put
  HasFirst,        \* a put of a piece the store holds writes nothing
  OneCommit,       \* a split piece's header and every part land in one commit
  RefillMissing    \* a put writes each part key the store does not hold

\* The bytes each part holds, how many parts the split piece has, and the
\* longest piece there is: numbers small enough to corrupt every way.
PART_LEN == 2
COUNT == 3
MAX_PIECE_LEN == 6

\* The parts of the split piece.
Parts == 0..COUNT-1

\* A piece past the longest piece: its put is what RefuseTooBig guards.
HUGE_LEN == MAX_PIECE_LEN + 1

VARIABLES
  whole,       \* the stored value under the whole piece's key: "none" or "held", or "other" bytes
  header,      \* the stored value under the split piece's key: "none" or "held"
  part,        \* part `i`'s stored value: "held", "none", "short", "long" or "other"
  wholeOf,     \* the last read of the piece stored whole: "none", "ok", "refused" or "wrong"
  splitOf,     \* the last whole read of the split piece, the same four
  windowOf,    \* the last window read inside one part of the split piece, the same four
  wholeSplitOf,\* the last window read covering the whole split piece, the same four
  hugeOf,      \* the last put past the longest piece: "none", "refused" or "written"
  rePut,       \* the last re-put of the split piece: "none", "held", "damaged" or "missing"
  rePutWrote,  \* whether the last re-put wrote anything
  putBroke     \* whether a put left a header naming a part the store does not hold

vars == <<whole, header, part, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, rePut, rePutWrote, putBroke>>

\* The four answers a read gives, and the three a put does.
Answer == {"none", "ok", "refused", "wrong"}
Stored == {"none", "held", "other"}

\* Every variable holds what its comment says.
TypeOK ==
  /\ whole \in Stored
  /\ header \in {"none", "held"}
  /\ part \in [Parts -> {"held", "none", "short", "long", "other"}]
  /\ wholeOf \in Answer /\ splitOf \in Answer
  /\ windowOf \in Answer /\ wholeSplitOf \in Answer
  /\ hugeOf \in {"none", "refused", "written"}
  /\ rePut \in {"none", "held", "damaged", "missing"}
  /\ rePutWrote \in BOOLEAN
  /\ putBroke \in BOOLEAN

\* Nothing stored, nothing read, nothing put.
Init ==
  /\ whole = "none" /\ header = "none"
  /\ part = [i \in Parts |-> "none"]
  /\ wholeOf = "none" /\ splitOf = "none"
  /\ windowOf = "none" /\ wholeSplitOf = "none"
  /\ hugeOf = "none" /\ rePut = "none" /\ rePutWrote = FALSE /\ putBroke = FALSE

\* The writer puts the small piece: its tagged bytes under its piece key.
PutWhole ==
  /\ whole = "none"
  /\ whole' = "held"
  /\ putBroke' = FALSE
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<header, part, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf>>

\* The writer puts the larger piece: a header under its piece key and every
\* part under its part key (`PutPiece::run`), in one commit when OneCommit
\* holds. Without it the header and each part commit on their own, so a put
\* that stops part way leaves a header naming parts the store does not hold.
PutSplit ==
  /\ header = "none"
  /\ header' = "held"
  /\ IF OneCommit
       THEN part' = [i \in Parts |-> "held"]
       ELSE \E S \in SUBSET Parts : part' = [i \in Parts |-> IF i \in S THEN "held" ELSE "none"]
  /\ putBroke' = \E i \in Parts : part'[i] = "none"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf>>

\* The writer puts a piece past the longest one. Refused, the caller learns at
\* the write; otherwise the header naming it is written and every read of it is
\* refused, so a put returned a hash for a piece nothing can read.
PutHuge ==
  /\ hugeOf = "none"
  /\ hugeOf' = IF RefuseTooBig THEN "refused" ELSE "written"
  /\ putBroke' = FALSE
  /\ UNCHANGED <<whole, header, part, wholeOf, splitOf, windowOf, wholeSplitOf, rePut, rePutWrote>>

\* The writer puts the split piece again, while every part is held. With
\* HasFirst it writes nothing, because the store already holds every key
\* (`PutPiece::run` checks `has`). A re-put of a whole piece whose bytes are
\* other is the same skip and is not modelled here.
RePutHeld ==
  /\ header = "held"
  /\ \A i \in Parts : part[i] = "held"
  /\ rePut' = "held"
  /\ rePutWrote' = ~HasFirst
  /\ UNCHANGED <<whole, header, part, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* The writer puts the split piece again, after a part was damaged: a re-put
\* over a part holding other bytes, a short one or a long one (`PutPiece::run`,
\* `PieceStore::put`). Every part key is there, so with HasFirst the put
\* skips each one and the damage stays: every read still refuses the piece.
\* Without HasFirst the put rewrites every part, which is a repair the code has
\* no path for. A part the store lacks has its own step, RePutMissing.
RePutDamaged ==
  /\ header = "held"
  /\ \A i \in Parts : part[i] # "none"
  /\ \E i \in Parts : part[i] \in {"short", "long", "other"}
  /\ rePut' = "damaged"
  /\ rePutWrote' = ~HasFirst
  /\ part' = IF HasFirst THEN part ELSE [i \in Parts |-> "held"]
  /\ putBroke' = FALSE
  /\ UNCHANGED <<whole, header, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf>>

\* The writer puts the split piece again, with a part missing: a put that
\* stopped part way left a header naming a part the store does not hold. A key
\* the store lacks is written and a key it holds is skipped (`PutPiece::run`
\* asks `has` per key), so with RefillMissing the missing part is written back
\* and a damaged one is left as it is. Without RefillMissing nothing is written
\* and the part stays missing; without HasFirst every part is rewritten.
RePutMissing ==
  /\ header = "held"
  /\ \E i \in Parts : part[i] = "none"
  /\ rePut' = "missing"
  /\ rePutWrote' = IF HasFirst THEN RefillMissing ELSE TRUE
  /\ part' = IF HasFirst
               THEN IF RefillMissing
                      THEN [i \in Parts |-> IF part[i] = "none" THEN "held" ELSE part[i]]
                      ELSE part
               ELSE [i \in Parts |-> "held"]
  /\ UNCHANGED <<whole, header, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* A put, a restore or a bug leaves other bytes under the small piece's key:
\* the same tagged shape, so every reader decodes them, and not the piece.
CorruptWhole ==
  /\ whole = "held"
  /\ whole' = "other"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<header, part, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* The same under a part key: fewer bytes than the header names, more, or the
\* same count of other bytes.
CorruptPart(i, kind) ==
  /\ header = "held"
  /\ part[i] = "held"
  /\ kind \in {"short", "long", "other"}
  /\ part' = [part EXCEPT ![i] = kind]
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* A part key the store no longer holds while its header is there: a restore
\* from a damaged backup, a test, a bug. A put that stopped part way would be
\* the same state and is what OneCommit guards.
LosePart(i) ==
  /\ header = "held"
  /\ part[i] = "held"
  /\ part' = [part EXCEPT ![i] = "none"]
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, wholeOf, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* A part whose stored length is not the length its header names.
WrongLen(i) == part[i] = "short" \/ part[i] = "long"

\* A read of the piece stored whole, whole or a window of it: the tagged bytes
\* are checked against the name before any window is taken out of them
\* (`read_in`, `verify`).
ReadWholePiece ==
  /\ wholeOf' =
       IF whole = "none" THEN "none"
       ELSE IF whole = "held" THEN "ok"
       ELSE IF VerifyWholeRead THEN "refused" ELSE "wrong"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, part, splitOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* `get` of the split piece: every part is read, so the assembled piece is
\* checked against its name (`read_in`, `verify`).
ReadSplit ==
  /\ splitOf' =
       IF header = "none" THEN "none"
       ELSE IF \E i \in Parts : part[i] = "none" THEN "refused"
       ELSE IF \E i \in Parts : WrongLen(i) /\ CheckPartLen THEN "refused"
       ELSE IF \A i \in Parts : part[i] = "held" THEN "ok"
       ELSE IF VerifyPartsRead THEN "refused" ELSE "wrong"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, part, wholeOf, windowOf, wholeSplitOf, hugeOf, putBroke>>

\* `read_range` of a window that stays inside part `i`: only that part is read,
\* so its length is all there is to check.
ReadWindow(i) ==
  /\ windowOf' =
       IF header = "none" THEN "none"
       ELSE IF part[i] = "none" THEN "refused"
       ELSE IF WrongLen(i) THEN IF CheckPartLen THEN "refused" ELSE "wrong"
       ELSE "ok"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, part, wholeOf, splitOf, wholeSplitOf, hugeOf, putBroke>>

\* `read_range` of a window covering the whole split piece: every part is read,
\* so the piece is checked against its name.
ReadWholeWindow ==
  /\ wholeSplitOf' =
       IF header = "none" THEN "none"
       ELSE IF \E i \in Parts : part[i] = "none" THEN "refused"
       ELSE IF \E i \in Parts : WrongLen(i) /\ CheckPartLen THEN "refused"
       ELSE IF \A i \in Parts : part[i] = "held" THEN "ok"
       ELSE IF VerifyPartsRead THEN "refused" ELSE "wrong"
  /\ rePut' = "none" /\ rePutWrote' = FALSE
  /\ UNCHANGED <<whole, header, part, wholeOf, splitOf, windowOf, hugeOf, putBroke>>

\* Any of the steps above, in any order.
Next ==
  \/ PutWhole \/ PutSplit \/ PutHuge \/ RePutHeld
  \/ CorruptWhole
  \/ \E i \in Parts : CorruptPart(i, "short") \/ CorruptPart(i, "long")
  \/ \E i \in Parts : CorruptPart(i, "other")
  \/ ReadWholePiece \/ ReadSplit \/ ReadWholeWindow
  \/ \E i \in Parts : ReadWindow(i)
  \/ RePutDamaged \/ RePutMissing
  \/ \E i \in Parts : LosePart(i)

Spec == Init /\ [][Next]_vars

\* A read of the piece stored whole is the piece or a refusal, never other bytes.
WholeReadIsThePiece == wholeOf # "wrong"

\* A read holding every part of the split piece is the piece or a refusal.
SplitReadIsThePiece == splitOf # "wrong"

\* A window covering the whole split piece is the piece or a refusal.
WholeWindowIsThePiece == wholeSplitOf # "wrong"

\* A window never serves bytes out of a part whose length its header does not
\* name, so `get` and `read_range` never disagree about one store state.
WindowChecksPartLen == windowOf # "wrong"

\* A put into a store that holds none of the piece, and a put past the longest
\* piece, hand back a hash only for a piece a read returns. A re-put over a
\* damaged store is the separate case RePutDamagedIsRefused states.
APutIsReadable == hugeOf # "written"

\* A second put of a piece the store holds completely writes nothing.
RePutWritesNothing ==
  rePut \in {"none", "held", "damaged"} => rePutWrote = FALSE

\* A re-put of a split piece whose stored parts were damaged writes nothing and
\* leaves the damage, so the piece stays refused by every read (SplitReadIsThePiece,
\* WindowChecksPartLen) rather than returning bytes that are not it.
RePutDamagedIsRefused ==
  rePut = "damaged" => (rePutWrote = FALSE /\ \E i \in Parts : part[i] \in {"short", "long", "other"})

\* A re-put of a split piece with a part missing writes the missing part back
\* and leaves a damaged one as it is, so a part a header names is never left
\* absent.
RePutRebuildsMissing ==
  rePut = "missing" => \A i \in Parts : part[i] # "none"

\* A re-put of a split piece whose stored parts were damaged leaves every part
\* key present: nothing is missing for the put to write back.
RePutDamagedHoldsEveryPart ==
  rePut = "damaged" => \A i \in Parts : part[i] # "none"

\* A put writes the piece whole or writes nothing: a put never leaves a header
\* under a piece key naming a part the store does not hold, so a read of what a
\* put stored never finds one missing.
PutWritesThePieceWhole == putBroke = FALSE

================================================================================
