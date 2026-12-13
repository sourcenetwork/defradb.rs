--------------------------- MODULE ForeignPolicyLineage ---------------------------
\* The story, in plain words.
\*
\* A node decides a policy against another deployment's home through a
\* light client that trusts the home's consensus key and the genesis block
\* the node was given. The key alone does not name one history: another
\* history finalized under the same key can be served to the node. So every
\* read counts only once the revision it was answered at is proven, by the
\* ancestry its finalized block commits to, to descend from the genesis.
\*
\* The node proves a revision from a revision it already proved below it,
\* its anchors (the highest proven revision of each term, and the highest
\* at or below the height the light client held when it recorded it), and
\* from the genesis only when no anchor proves it. The home serves an ancestry proof
\* only down to the floor of the history it keeps, which rises as it prunes.
\* A later term voids the blocks above its cut, so an anchor of the earlier
\* term above the cut is not an ancestor of the later term's blocks.
\*
\* The history here: the configured line "a" from the genesis at height 0
\* to H, the line "t" of term 1 that leaves "a" above height Cut, and the
\* line "o" of another genesis under the same key. The home serves any
\* revision of any line, at any time.
\*
\* What must never happen:
\*   - a read counts at a revision that does not descend from the genesis
\*     - INV_AcceptedDescends, and no anchor is such a revision
\*     - INV_AnchorsDescend;
\*   - the home is refused at a revision that descends from the genesis
\*     - INV_RefusedOnlyOther;
\*   - a read is unavailable while an anchor at or above the home's floor
\*     proves its revision - INV_ProvenWhileAnchored.
\*
\* Rust owners: crates/engine/vera/src/vera_rs/provider/lineage.rs
\* Lineage::proves_keeping, Lineage::record; crates/engine/vera/src/vera_rs/provider/foreign.rs
\* ForeignProvider::descends, ForeignProvider::read.
EXTENDS Naturals

\* Each RED configuration plants exactly one bug by naming it here.
CONSTANT Bug

H == 3
Cut == 1

Block(line, height) == [line |-> line, h |-> height]

Genesis == Block("a", 0)

Blocks ==
  {Block("a", k) : k \in 0..H}
    \cup {Block("t", k) : k \in (Cut + 1)..H}
    \cup {Block("o", k) : k \in 0..H}

\* A revision the home can answer at: every block above its genesis.
Revisions == {b \in Blocks : b.h >= 1}

Term(b) == IF b.line = "t" THEN 1 ELSE 0

\* The block of `b`'s history at height `k`.
Line(b, k) == IF b.line = "t" /\ k <= Cut THEN Block("a", k) ELSE Block(b.line, k)

Ancestor(x, b) == x.h < b.h /\ Line(b, x.h) = x

Descends(b) == b = Genesis \/ Ancestor(Genesis, b)

VARIABLES
  anchors,  \* the revisions the node proved: each term's highest, and the
            \* one the light client held while a higher one was recorded
  proven,   \* every revision the node ever proved, kept whatever is dropped
  held,     \* the height of the revision the light client holds
  floor,    \* the lowest height the home still proves from
  last      \* the revision of the last read and what became of it

vars == <<anchors, proven, held, floor, last>>

\* Nothing is proven and the home keeps its whole history.
Init ==
  /\ anchors = {}         \* no revision proven
  /\ proven = {}          \* nothing ever proven
  /\ held = 0             \* the light client holds the genesis
  /\ floor = 0            \* the home proves from its genesis
  /\ last = [rev |-> Genesis, outcome |-> "none"]

\* An ancestry proof from `x` to `b` that the home serves and that verifies.
Proves(x, b) == x.h >= floor /\ Ancestor(x, b)

\* The highest anchor below `b`.
Newest(b) ==
  CHOOSE x \in {y \in anchors : y.h < b.h} :
    \A y \in {z \in anchors : z.h < b.h} : y.h <= x.h

\* What the node makes of a read at `b`: proven once any anchor below it, or
\* the genesis, proves it; refused only once evidence verifies a different
\* genesis. Junk is a response that decodes but proves neither identity.
Outcome(b, junk) ==
  CASE b \in anchors -> "proven"
    [] Bug = "noProof" -> "proven"
    [] Bug = "anchorRefuses" /\ \E x \in anchors : x.h < b.h ->
         IF Proves(Newest(b), b) THEN "proven" ELSE "refused"
    [] Bug = "genesisOnly" ->
         IF floor > 0 THEN "unavailable"
         ELSE IF Ancestor(Genesis, b) THEN "proven" ELSE "refused"
    [] \E x \in anchors : Proves(x, b) -> "proven"
    [] ~junk /\ Proves(Genesis, b) -> "proven"
    [] Bug = "junkRefuses" /\ junk -> "refused"
    [] floor = 0 /\ ~junk -> "refused"
    [] OTHER -> "unavailable"

\* The highest of each term among `set`.
Highest(set) == {x \in set : ~\E y \in set : Term(y) = Term(x) /\ y.h > x.h}

\* The highest of `set` in `term`.
HighestOf(set, term) ==
  CHOOSE x \in {y \in set : Term(y) = term} :
    \A y \in {z \in set : Term(z) = term} : y.h <= x.h

\* The anchors kept after proving `b`: each term's highest, and `kept`, the
\* highest anchor at or below the height the light client held. Under
\* `dropHeld` the held anchor is dropped, which is the bug a RED
\* configuration plants.
Kept(set, kept) ==
  LET highest == Highest(set)
      below == {x \in set : x.h <= kept}
  IN IF Bug = "dropHeld" \/ kept = 0
     THEN highest
     ELSE highest \cup {x \in below :
       ~\E y \in below : Term(y) = Term(x) /\ y.h > x.h
       /\ x.h < HighestOf(highest, Term(x)).h}

\* The light client holds a revision it proved, and never goes back from a
\* height it held.
Advance(b) ==
  /\ b \in anchors
  /\ b.h > held
  /\ held' = b.h
  /\ UNCHANGED <<anchors, proven, floor, last>>

\* The home answers a read at a revision of its choosing. `seen` is the
\* height the read saw when it started, at most the height held now: a read
\* in flight across an `Advance`. The code asks for the held height when it
\* records; under `staleHeld` it uses the one it saw, which drops an anchor
\* an overlapping read kept.
Read(b, junk, seen) ==
  /\ seen <= held
  /\ last' = [rev |-> b, outcome |-> Outcome(b, junk)]
  /\ anchors' = IF Outcome(b, junk) = "proven"
                THEN Kept(anchors \cup {b}, IF Bug = "staleHeld" THEN seen ELSE held)
                ELSE anchors
  /\ proven' = IF Outcome(b, junk) = "proven" THEN proven \cup {b} ELSE proven
  /\ UNCHANGED <<held, floor>>

\* The home prunes a block of its history.
Prune ==
  /\ floor < H
  /\ floor' = floor + 1
  /\ UNCHANGED <<anchors, proven, held, last>>

Next ==
  \/ Prune
  \/ \E b \in Revisions : Advance(b)
  \/ \E b \in Revisions, junk \in BOOLEAN, seen \in 0..H : Read(b, junk, seen)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ anchors \subseteq Revisions
  /\ proven \subseteq Revisions
  /\ held \in 0..H
  /\ floor \in 0..H
  /\ last.outcome \in {"none", "proven", "refused", "unavailable"}

INV_AcceptedDescends == last.outcome = "proven" => Descends(last.rev)

INV_AnchorsDescend == \A x \in anchors : Descends(x)

INV_RefusedOnlyOther == last.outcome = "refused" => ~Descends(last.rev)

INV_ProvenWhileAnchored ==
  last.outcome = "unavailable" => ~\E x \in anchors : Proves(x, last.rev)

\* The revision the light client holds keeps its anchor: a read recorded
\* while it holds that height never drops it, so a home that pruned the
\* genesis still proves the held header.
INV_HeldRevisionProvable ==
  held > 0 => \E x \in anchors : x.h = held
=============================================================================
