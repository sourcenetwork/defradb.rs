---- MODULE BackupIncremental ----
\* The story, in plain words.
\*
\* A node holds one document whose history is a DAG of blocks. Every block
\* links the blocks it builds on: a composite block links the composite heads
\* it supersedes and the field blocks it carries, a field block links the
\* field block it grew from. Each block also carries a priority, but a peer
\* sends whatever priority it likes and a merge stores the one it was sent -
\* so a block can arrive with a priority no higher than its parent's.
\*
\* Backups come in a chain: a full backup, then incrementals that name their
\* parents by trailer CID. An incremental is handed the chain's files with
\* --parent. It reads their headers and their document entries, one entry a
\* document, and never their blocks: all it learns of a document is the heads
\* its newest chain file names for it.
\*
\* The history in this model, fixed in advance (the sample DAG):
\*   - G, the genesis composite, carries the field block fG;
\*   - CA grew on G and carries fA: these are the heads the full backup
\*     captured, so it carried CA, fA, G and fG;
\*   - CB and CC grew on CA, carrying fB and fC: the chain's one incremental
\*     ran at those heads and carried {CB, CC, fB, fC}, stopping at the full
\*     backup's four blocks below them;
\*   - CD arrives late from a peer: it grew on CA, below that incremental's
\*     heads, carries fD, and its priority is 2 - no higher than its parent
\*     CA's, because the peer wrote it so;
\*   - M merges every branch (CB, CC, CD) and carries fM, so the document's
\*     heads are now {M, fM}.
\*
\* The backup this model is about then runs. It must carry the blocks the
\* document's heads reach now that the chain does not hold, and nothing else.
\*
\* How it decides: two frontiers, one from the heads now and one from the
\* heads the chain names, each block taken from the highest priority first,
\* the way `git rev-list new ^old` uses generation numbers.
\*   - The old frontier is seeded with the chain's heads. A block it takes is
\*     old - the chain holds it - and its links join the old frontier.
\*   - The new frontier is seeded with the heads now. A block it takes is
\*     carried unless the old frontier has already reached it; its links join
\*     the new frontier.
\*   - An old frontier block is taken whenever its priority is at least the
\*     new frontier's highest; a new block only when its priority is strictly
\*     higher. That keeps the old frontier at or above the new one, so a
\*     block the chain reaches is reached before the new side would carry it.
\*   - The walk ends when the new frontier is empty.
\*
\* Why it cannot miss: the old frontier reaches only blocks the chain's heads
\* reach by their links, and every chain file is closed under links, so every
\* block the old frontier reaches is in the chain. A block is called old only
\* when the old frontier reached it. So a block the document's heads reach
\* now that the chain does not hold is never called old: it is carried,
\* whatever priority it carries. That is what catches CD and fD, late, below
\* the chain's heads and at their parent's priority.
\*
\* Why it can resend: the rule that lets the old frontier fall behind is
\* that every link goes to a lower priority than its block. This node writes
\* so, but a peer's block keeps its own priority, so a link can point at a
\* block of the same or a higher priority. The old frontier can then be
\* behind a chain block the new side reaches first, and the file holds that
\* chain block again. The model's GREEN instance has such an inverted pair
\* (CD, fD at their parents' priority) and the chain blocks below them are
\* still not resent, because CD and fD are not in the chain; the resend is
\* possible in general, harmless (an import applies a block it holds and
\* changes nothing) and never a miss.
\*
\* What must never happen:
\*   1. a block the document's heads reach now being in neither the chain nor
\*      this backup - INV_ChainComplete. The chain plus this backup must
\*      restore the document as it is now, and a block in neither is lost;
\*   2. this backup carrying a block the chain already holds -
\*      INV_NoOldResent. A block sent twice is not lost, but it wastes the
\*      increment's point and, on restore, tries to merge twice;
\*   3. this backup carrying a block the store does not hold -
\*      INV_OnlyPresentCarried: the walk reads blocks, it cannot invent them;
\*   4. the increment being short or padded - INV_ExactIncrement: once the
\*      walk is done it carries exactly the blocks the chain lacks.
\*
\* The guards, each with a RED configuration that breaks one:
\*   - OldIsReached (soundness): a block is old because the old frontier
\*     reached it by descending the chain's heads, never because its priority
\*     is low. A RED configuration decides by priority alone
\*     (Red_PriorityCutoff): a block at or below the highest priority among
\*     the chain's heads is taken for old. CD's priority is 2 - no higher
\*     than its parent's - so it is skipped, and fD is reachable only
\*     through it: both are lost (INV_ChainComplete). M and fM are above the
\*     cutoff and are carried, so the archive still looks plausible.
\*   - OldDoesNotEndTheWalk: a chain block stops descent down its branch,
\*     and only there; another branch's new blocks are judged. A RED
\*     configuration ends the whole walk at the first chain block it meets
\*     (Red_StopAtOldHeads). The walk queues CB and CC, the chain's heads,
\*     beside the late block CD, so a walk that takes CB first ends without
\*     ever judging CD or fD: they are in neither the chain nor this backup
\*     (INV_ChainComplete).
\*   - TheOldSideExists: without it, nothing can be called old, and the walk
\*     resends the chain (Red_NoOldSide, INV_NoOldResent). It loses nothing;
\*     it is the "always full backup" the increment exists to avoid.
\*
\* What is abstracted: one document whose whole DAG is fixed; nothing is
\* pruned, so every block that arrived is still there; each chain file is
\* closed under links, which BackupSnapshot.tla proves a full export produces
\* and the walk below reproduces for an incremental. Left out: the archive
\* trailer and record format that name each backup (a record format, not a
\* walk), collection histories, records, pages and compression.
\*
\* Code it models:
\*   crates/database/db/src/backup/car_export/run.rs run, check_documents;
\*     crates/database/db/src/backup/car_export/document.rs walk, ordered
\*     (the two-side frontier, which this model's GREEN configuration
\*     restates for one document);
\*   crates/database/db/src/backup/car_export/docs.rs heads (the heads a
\*     DocEntry names) and crates/database/db/src/block/heads/document.rs
\*     load, live_cids;
\*   crates/database/db/src/merge/merge_handler/composite_heads.rs
\*     update_heads (a peer merge publishes each head at the priority the
\*     peer sent, not one this node computed, so a priority can go backwards);
\*   the incremental CAR backup this issue specifies (#4116).

EXTENDS Naturals, FiniteSets

CONSTANTS
  \* "none": the contract's two frontiers | "priorityCutoff": priority alone
  \* decides old | "stopAtOldHeads": one chain block ends the whole walk |
  \* "noOldSide": nothing is ever old. Which planted bug this run checks.
  WalkBug,
  \* "ordered": every block of the chain links a lower or equal priority, so
  \* the old frontier never lags and no chain block is resent | "inverted":
  \* a peer wrote CB at priority 1 linking CA at 2 and fB at 3, a priority
  \* inversion in the chain itself; the walk may then carry a chain block
  \* again, which is harmless and never a miss.
  PriorityOrder

\* Every composite block of the one document. The full backup captured CA;
\* CB and CC branch off it; CD arrives late on CA; M merges all three.
Composites == {"G", "CA", "CB", "CC", "CD", "M"}

\* Every field block, one per composite: each composite carries its own.
Fields == {"fG", "fA", "fB", "fC", "fD", "fM"}

\* Every block.
Blocks == Composites \cup Fields

\* What each block links: a composite's heads and the field blocks it carries;
\* a field block's field head. G and fG are the genesis blocks of their DAGs.
Edges(b) ==
  CASE b = "G"  -> {"fG"}                    \* the genesis composite carries its field block
    [] b = "CA" -> {"G", "fA"}               \* grows on G, carries field block fA
    [] b = "CB" -> {"CA", "fB"}              \* one branch the full backup captured, carries fB
    [] b = "CC" -> {"CA", "fC"}              \* the other branch it captured, carries fC
    [] b = "CD" -> {"CA", "fD"}              \* late and from a peer: grows on CA, carries fD
    [] b = "M"  -> {"CB", "CC", "CD", "fM"}  \* the merge over every branch, carries fM
    [] b = "fA" -> {"fG"}                    \* a field block grows on the field head
    [] b = "fB" -> {"fA"}                    \* and so does each branch's
    [] b = "fC" -> {"fA"}
    [] b = "fD" -> {"fA"}
    [] b = "fM" -> {"fB", "fC", "fD"}        \* the merge's field block joins all field branches
    [] OTHER    -> {}                        \* the genesis field block links nothing

\* Every block links only blocks of the model, so the closure below terminates.
ASSUME \A b \in Blocks : Edges(b) \subseteq Blocks

\* Every block's priority as it is stored. This node computes its own writes;
\* a peer's block carries the priority the peer sent, which is why CD and fD
\* are allowed to sit at their parents' level.
Prio(b) ==
  CASE b = "G"  -> 1   \* a create: the genesis composite is priority 1
    [] b = "CA" -> 2   \* its highest head is G at 1
    [] b = "CB" -> IF PriorityOrder = "inverted" THEN 1 ELSE 3
                       \* its head CA is 2: normally 3, but a peer may write it lower
    [] b = "CC" -> IF PriorityOrder = "inverted" THEN 1 ELSE 3
                       \* concurrent with CB on the same head CA: same priority
    [] b = "CD" -> 2   \* the peer sent 2: not above its parent CA, and legal
    [] b = "M"  -> 4   \* its highest head is CB or CC at 3
    [] b = "fG" -> 1   \* a create's field block is priority 1
    [] b = "fA" -> 2   \* its field head fG is 1
    [] b = "fB" -> IF PriorityOrder = "inverted" THEN 1 ELSE 3
                       \* its field head fA is 2
    [] b = "fC" -> IF PriorityOrder = "inverted" THEN 1 ELSE 3
    [] b = "fD" -> 2   \* the peer sent 2: not above its field parent fA either
    [] b = "fM" -> 4   \* its field heads fB and fC are 3
    [] OTHER   -> 0

\* Every block reachable from a set of blocks, that set's blocks included.
RECURSIVE Reach(_)
\* A set reaches itself plus whatever its blocks reach.
Reach(S) == S \cup UNION { Reach(Edges(b)) : b \in S }

\* The heads the full backup captured: the two composite branches and their
\* field heads.
FullHeads == {"CA", "fA"}

\* Every block the full backup carried: the closure of the heads it captured.
FullCarried == Reach(FullHeads)

\* The heads the chain's newest file names for the document: the increment's.
ChainHeads == {"CB", "fB", "CC", "fC"}

\* Every block the chain holds for this document: the closure of those heads.
\* This is what the walk descends from the old side, never a CID list.
ChainFiles == Reach(ChainHeads)

\* Each backup in the chain is closed under links: every block it holds links
\* only blocks the chain holds. That is what makes a block the old frontier
\* reaches the chain's.
ASSUME \A b \in ChainFiles : Edges(b) \subseteq ChainFiles

\* Whether the chain has no priority inversion: every block of the chain links
\* a block of lower or equal priority. Equal is allowed: a chain block queued
\* at its parent's priority is still taken before a new block at that priority.
\* This node's own writes hold it; a peer's block keeps the priority it was
\* sent, so PriorityOrder = "inverted" models a chain with a link that rises.
\* The old frontier can then lag behind a chain block the new side meets first
\* and carry that chain block again. That is harmless (an import applies a
\* block it already holds and changes nothing) and never a miss; the no-resend
\* and exactness invariants below are therefore conditional on Ordered.
Ordered == \A b \in ChainFiles : \A link \in Edges(b) : Prio(link) <= Prio(b)

ASSUME PriorityOrder \in {"ordered", "inverted"}
ASSUME Ordered = (PriorityOrder = "ordered")

\* The heads the document has now, after the merge landed on every branch.
HeadsNow == {"M", "fM"}

\* Every block this backup must carry is reachable from the heads now, so a
\* correct difference exists and the model is about the walk, not a stale
\* chain.
ASSUME Blocks \ ChainFiles \subseteq Reach(HeadsNow)

\* The largest priority among a set of blocks; 0 for none, below every block's.
MaxPrio(S) == IF S = {} THEN 0
              ELSE CHOOSE m \in {Prio(b) : b \in S} : \A x \in {Prio(b) : b \in S} : x <= m

\* The highest priority among the chain's heads. The priority-cutoff bug uses
\* it as a stand-in for "the chain holds this block".
MaxOldPrio == MaxPrio(ChainHeads)

\* The priority-inversion input this model exists for: the peer block CD and
\* its field block sit at their parents' level, not above it, because a peer
\* merge stores the priority the peer sent. A walk that ordered blocks by
\* priority alone, without the old frontier, misjudges exactly these.
ASSUME /\ Prio("CD") <= Prio("CA")
       /\ Prio("fD") <= Prio("fA")

\* The walk bugs the model can plant.
ASSUME WalkBug \in {"none", "priorityCutoff", "stopAtOldHeads", "noOldSide"}

VARIABLES
  present, \* the blocks the store holds now
  arrived, \* the late peer block and its field block have arrived
  merged,  \* the merge has landed and the heads moved to it
  heads,   \* the heads the document's DocEntry records for this backup
  phase,   \* "before" this backup runs, "walking" its walk runs, "done" it finished
  newq,    \* the new frontier: blocks still to judge from the heads now
  oldq,    \* the old frontier: blocks still to judge from the chain's heads
  oldseen, \* every block the old frontier has reached: the chain's, by descent
  inc      \* the blocks this backup has carried so far

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ present \subseteq Blocks
  /\ arrived \in BOOLEAN
  /\ merged \in BOOLEAN
  /\ heads \in {{}, HeadsNow}
  /\ phase \in {"before", "walking", "done"}
  /\ newq \subseteq Blocks
  /\ oldq \subseteq Blocks
  /\ oldseen \subseteq Blocks
  /\ inc \subseteq Blocks

\* The whole state in one tuple, so a step that touches one part can leave the
\* rest alone.
vars == <<present, arrived, merged, heads, phase, newq, oldq, oldseen, inc>>

\* Before this backup runs: the store holds what the chain holds, the late
\* peer block has not arrived, the merge has not landed.
Init ==
  /\ present = ChainFiles    \* the store, as the chain left it
  /\ arrived = FALSE         \* the late peer block has not arrived
  /\ merged = FALSE          \* the merge has not landed
  /\ heads = {}              \* this backup has recorded no heads
  /\ phase = "before"        \* it has not started
  /\ newq = {}               \* its frontiers are empty
  /\ oldq = {}
  /\ oldseen = {}
  /\ inc = {}                \* it has carried nothing

\* The late peer block arrives: it grows on CA, below the chain incremental's
\* heads, at its parent's priority, so it joins no branch the chain captured.
\* Its field block arrives too.
LateArrival ==
  /\ ~arrived                              \* it has not arrived yet
  /\ present' = present \cup {"CD", "fD"}  \* the block and its field block are stored
  /\ arrived' = TRUE
  /\ UNCHANGED <<merged, heads, phase, newq, oldq, oldseen, inc>>

\* The merge lands on top of every branch, the chain's two and the late one,
\* so the document's heads move to it. It waits for the blocks it links, as a
\* merge always waits for its parents.
Merge ==
  /\ arrived                              \* the late block is there
  /\ ~merged                              \* the merge has not landed
  /\ {"CD", "fD"} \subseteq present       \* and its parents are stored
  /\ present' = present \cup {"M", "fM"}  \* the merge block and its field block are stored
  /\ merged' = TRUE
  /\ UNCHANGED <<arrived, heads, phase, newq, oldq, oldseen, inc>>

\* This backup starts: it records the heads the document has now, queues them
\* on the new frontier, and, in the contract's walk, queues the chain's heads
\* on the old one. The chain's heads are read from the parent files, which are
\* fixed; no CID list of the chain is ever held.
Start ==
  /\ merged                               \* the heads have moved
  /\ phase = "before"                     \* this backup has not started
  /\ heads' = HeadsNow                    \* the heads its DocEntry records
  /\ newq' = HeadsNow                     \* its new frontier starts at them
  /\ oldq' = IF WalkBug = "none" THEN ChainHeads ELSE {}  \* its old frontier, in the contract
  /\ oldseen' = oldq'                     \* the old frontier has reached what it starts from
  /\ inc' = {}                            \* and it has carried nothing
  /\ phase' = "walking"                   \* its walk runs
  /\ UNCHANGED <<present, arrived, merged>>

\* The old side takes the highest-priority block of its frontier, whenever
\* that is at least the new side's highest. It is old: it is not carried, and
\* its links join the old frontier.
OldStep(b) ==
  /\ WalkBug = "none"                     \* the contract has an old side
  /\ phase = "walking"                    \* the walk runs
  /\ b \in oldq                          \* this block is on the old frontier
  /\ b \in present                        \* and the store holds it
  /\ \A other \in oldq : Prio(b) >= Prio(other)          \* the highest it holds
  /\ (newq = {} \/ Prio(b) >= MaxPrio(newq))             \* and not behind the new side
  /\ oldq' = (oldq \ {b}) \cup (Edges(b) \ oldseen)      \* judge it, queue its links
  /\ oldseen' = oldseen \cup {b}                         \* it is reached now
  /\ UNCHANGED <<present, arrived, merged, heads, phase, newq, inc>>

\* The new side takes the highest-priority block of its frontier, strictly
\* above the old side's highest so the old side never falls behind. A block
\* the old side reached is the chain's: not carried, and its links are the old
\* side's business. Any other block is new: carried, and its links join the new
\* frontier.
NewStep(b) ==
  /\ WalkBug = "none"                     \* the contract has two sides
  /\ phase = "walking"                    \* the walk runs
  /\ b \in newq                          \* this block is on the new frontier
  /\ b \in present                        \* and the store holds it
  /\ \A other \in newq : Prio(b) >= Prio(other)          \* the highest it holds
  /\ (oldq = {} \/ Prio(b) > MaxPrio(oldq))              \* strictly above the old side
  /\ LET carry == b \notin oldseen
     IN  /\ inc' = IF carry THEN inc \cup {b} ELSE inc   \* carry it, or drop it as old
         /\ newq' = (newq \ {b}) \cup (IF carry THEN Edges(b) \ (oldseen \cup inc) ELSE {})
  /\ UNCHANGED <<present, arrived, merged, heads, phase, oldq, oldseen>>

\* The new side judges one block of the buggy walks, which have no old side
\* and decide old themselves: by priority at or below the chain's highest
\* (priorityCutoff), by membership in the chain for the whole walk's end
\* (stopAtOldHeads), or never (noOldSide).
BugStep(b) ==
  /\ WalkBug /= "none"
  /\ phase = "walking"
  /\ b \in newq
  /\ b \in present
  /\ \A other \in newq : Prio(b) >= Prio(other)          \* the highest it holds
  /\ LET cutoff == WalkBug = "priorityCutoff"
         old == CASE WalkBug = "priorityCutoff" -> Prio(b) <= MaxOldPrio
                  [] WalkBug = "stopAtOldHeads" -> b \in ChainFiles
                  [] OTHER -> FALSE
         stop == WalkBug = "stopAtOldHeads" /\ old     \* the stop bug: one old block ends the walk
         carry == ~old
     IN  /\ inc' = IF carry THEN inc \cup {b} ELSE inc
         /\ newq' = IF stop THEN {}
                    ELSE (newq \ {b}) \cup (IF carry THEN Edges(b) \ inc ELSE {})
  /\ UNCHANGED <<present, arrived, merged, heads, phase, oldq, oldseen>>

\* The walk has nothing left on the new frontier, so this backup is complete:
\* every block the heads reach has been judged and the old ones were not
\* carried.
Finish ==
  /\ phase = "walking"                    \* the walk runs
  /\ newq = {}                            \* and it has nothing left to judge
  /\ phase' = "done"                      \* this backup is complete
  /\ UNCHANGED <<present, arrived, merged, heads, newq, oldq, oldseen, inc>>

\* A finished backup does nothing more.
Done == phase = "done" /\ UNCHANGED vars

\* Every action any actor may take, in any order.
Next ==
  \/ LateArrival                          \* the late peer block arrives
  \/ Merge                                \* the merge lands on every branch
  \/ Start                                \* this backup records its heads
  \/ \E b \in Blocks : OldStep(b)         \* its old side judges one block
  \/ \E b \in Blocks : NewStep(b)         \* its new side judges one block
  \/ \E b \in Blocks : BugStep(b)         \* a planted bug judges one block
  \/ Finish                               \* it completes
  \/ Done                                 \* a finished backup does nothing more

\* The model: the actions above, in any order, or nothing once they settle.
Spec == Init /\ [][Next]_vars

\* Once this backup is complete, the chain and it together hold every block the
\* document's heads reach now: nothing the document still needs is lost. This
\* holds whatever the priorities are, since only descent calls a block old.
INV_ChainComplete ==
  phase = "done" => Reach(heads) \subseteq ChainFiles \cup inc

\* This backup never carries a block the chain already holds when the chain has
\* no priority inversion. With a peer-written rising link the walk may carry a
\* chain block again; the invariant is conditional on Ordered, while
\* INV_ChainComplete and INV_OnlyPresentCarried hold unconditionally.
INV_NoOldResent ==
  Ordered => inc \cap ChainFiles = {}

\* The walk is exact when the chain is ordered: this backup carries every block
\* the chain lacks and nothing else, so the increment is neither short nor
\* padded. Under a priority inversion it may hold a harmless chain block again.
INV_ExactIncrement ==
  Ordered /\ phase = "done" => inc = Blocks \ ChainFiles

\* The old unconditional no-resend claim, false under PriorityOrder =
\* "inverted": a resolving RED configuration checks that the walk can indeed
\* resend a chain block, so the conditional invariants above are not vacuous.
INV_UnconditionalNoOldResent ==
  inc \cap ChainFiles = {}

\* The walk only ever carries a block the store holds: the archive is made of
\* blocks that arrived, never of ones the walk assumed.
INV_OnlyPresentCarried ==
  inc \subseteq present

====
