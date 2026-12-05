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
\* its anchors (the highest proven revision of each term), and from the
\* genesis only when no anchor proves it. The home serves an ancestry proof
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
\* Lineage::proves, Lineage::record; crates/engine/vera/src/vera_rs/provider/foreign.rs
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
  anchors,  \* the revisions the node proved, the highest of each term
  floor,    \* the lowest height the home still proves from
  last      \* the revision of the last read and what became of it

vars == <<anchors, floor, last>>

\* Nothing is proven and the home keeps its whole history.
Init ==
  /\ anchors = {}         \* no revision proven
  /\ floor = 0            \* the home proves from its genesis
  /\ last = [rev |-> Genesis, outcome |-> "none"]

\* An ancestry proof from `x` to `b` that the home serves and that verifies.
Proves(x, b) == x.h >= floor /\ Ancestor(x, b)

\* The highest anchor below `b`.
Newest(b) ==
  CHOOSE x \in {y \in anchors : y.h < b.h} :
    \A y \in {z \in anchors : z.h < b.h} : y.h <= x.h

\* What the node makes of a read at `b`: proven once any anchor below it, or
\* the genesis, proves it; refused once the genesis is served and does not;
\* otherwise not yet proven. Each planted bug changes one step.
Outcome(b) ==
  CASE b \in anchors -> "proven"
    [] Bug = "noProof" -> "proven"
    [] Bug = "anchorRefuses" /\ \E x \in anchors : x.h < b.h ->
         IF Proves(Newest(b), b) THEN "proven" ELSE "refused"
    [] Bug = "genesisOnly" ->
         IF floor > 0 THEN "unavailable"
         ELSE IF Ancestor(Genesis, b) THEN "proven" ELSE "refused"
    [] \E x \in anchors \cup {Genesis} : Proves(x, b) -> "proven"
    [] floor = 0 -> "refused"
    [] OTHER -> "unavailable"

\* The highest of each term among `set`.
Highest(set) == {x \in set : ~\E y \in set : Term(y) = Term(x) /\ y.h > x.h}

\* The home answers a read at a revision of its choosing.
Read(b) ==
  /\ last' = [rev |-> b, outcome |-> Outcome(b)]
  /\ anchors' = IF Outcome(b) = "proven" THEN Highest(anchors \cup {b}) ELSE anchors
  /\ UNCHANGED floor

\* The home prunes a block of its history.
Prune ==
  /\ floor < H
  /\ floor' = floor + 1
  /\ UNCHANGED <<anchors, last>>

Next == Prune \/ \E b \in Revisions : Read(b)

Spec == Init /\ [][Next]_vars

TypeOK ==
  /\ anchors \subseteq Revisions
  /\ floor \in 0..H
  /\ last.outcome \in {"none", "proven", "refused", "unavailable"}

INV_AcceptedDescends == last.outcome = "proven" => Descends(last.rev)

INV_AnchorsDescend == \A x \in anchors : Descends(x)

INV_RefusedOnlyOther == last.outcome = "refused" => ~Descends(last.rev)

INV_ProvenWhileAnchored ==
  last.outcome = "unavailable" => ~\E x \in anchors : Proves(x, last.rev)
=============================================================================
