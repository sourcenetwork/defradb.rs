---- MODULE BackupIncremental ----
\* The story, in plain words.
\*
\* A node holds one document whose history is a DAG of blocks. Every block
\* links the blocks it builds on: a composite block links the composite heads
\* it supersedes and the field blocks it carries, a field block links the
\* field block it grew from. Each block also carries a priority, but a peer
\* sends whatever priority it likes and a merge stores the one it was sent -
\* so a block can arrive with a priority no higher than its parent's. Priority
\* therefore says nothing about which blocks an earlier backup holds.
\*
\* Backups come in a chain. The first was a full backup: it carried every
\* block the heads at that moment reached and wrote a block index beside its
\* archive, the list of CIDs it holds. Every later backup is an incremental:
\* it carries the blocks the chain does not hold and writes its own index,
\* which lists the CIDs it carried. An incremental backup is handed every file
\* of the chain with --parent and reads their CID lists.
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
\* How it decides: by membership in the chain. The chain is one set of CIDs -
\* every CID listed by every parent file, the full backup and the incrementals
\* after it. The walk keeps one queue, starting at the heads now. One step
\* takes a block off the queue and asks the set:
\*   - the set holds it: it is old. The chain already carries it, so it is
\*     not carried again and the walk does not go on to its parents: every
\*     backup in the chain is closed under links, so everything below it is in
\*     the chain too (OldStopsDescent);
\*   - the set does not hold it: it is new. This backup carries it and its
\*     parents join the queue.
\* The walk ends when the queue is empty: every block the heads reach has been
\* judged. No priority order is needed and no second frontier: what makes a
\* block old is that the chain's files list it (OldIsMembership).
\*
\* Who acts: the late peer block arrives, the merge lands, and the incremental
\* walk judges one queued block at a time.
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
\*   - OldStopsDescent: a block the chain holds stops the walk down that
\*     branch, and only there; it does not end the walk. A RED configuration
\*     ends the whole walk as soon as it takes one chain block off the queue
\*     (Red_StopAtOldHeads). The merge queues CB and CC, the chain's heads,
\*     beside the late block CD, so a walk that takes CB first ends without
\*     ever judging CD or fD: they are in neither the chain nor this backup
\*     (INV_ChainComplete).
\*   - OldIsMembership: the chain's files listing a block is what makes it
\*     old. A RED configuration decides by priority alone
\*     (Red_PriorityCutoff): a block at or below the highest priority among
\*     the chain incremental's heads is taken for old. CD's priority is 2 - no
\*     higher than its parent's - so it is skipped, and fD is reachable only
\*     through it: both are lost (INV_ChainComplete). M and fM are above the
\*     cutoff and are carried, so the archive still looks plausible.
\*
\* What is abstracted: one document whose whole DAG is fixed; nothing is
\* pruned, so every block that arrived is still there; the chain's CID set is
\* the closure of the heads each parent file names, which BackupSnapshot.tla
\* proves a full export produces and the walk below reproduces for an
\* incremental. Left out: the archive trailer and index format that name each
\* backup (a record format, not a walk), records, pages and compression.
\*
\* Code it models:
\*   crates/database/db/src/block/heads/document.rs load and
\*     document::live_cids (the heads a DocEntry names) and document::commit
\*     (the merge moves the heads forward over every branch it links)
\*   crates/database/db/src/merge/merge_handler/composite_heads.rs
\*     update_heads (a peer merge publishes each head at the priority the peer
\*     sent, not one this node computed, so a priority can go backwards)
\*   the incremental CAR backup this issue specifies (#4116), written later:
\*     for every document whose heads changed, the walk from the heads now,
\*     carrying each block the parent files passed with --parent do not list
\*     and descending only through the blocks it carries.

EXTENDS Naturals, FiniteSets

CONSTANTS
  \* "none": the contract's walk | "stopAtOldHeads": one chain block ends the
  \* whole walk | "priorityCutoff": priority alone decides old. Which planted
  \* bug this run checks.
  WalkBug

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
    [] b = "CB" -> 3   \* its head CA is 2
    [] b = "CC" -> 3   \* concurrent with CB on the same head CA: same priority
    [] b = "CD" -> 2   \* the peer sent 2: not above its parent CA, and legal
    [] b = "M"  -> 4   \* its highest head is CB or CC at 3
    [] b = "fG" -> 1   \* a create's field block is priority 1
    [] b = "fA" -> 2   \* its field head fG is 1
    [] b = "fB" -> 3   \* its field head fA is 2
    [] b = "fC" -> 3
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

\* The heads the chain's incremental captured.
IncHeads == {"CB", "fB", "CC", "fC"}

\* Every block the full backup carried: the closure of the heads it captured.
FullCarried == Reach(FullHeads)

\* Every block the chain's incremental carried: what it reached that the full
\* backup did not already hold. It carried exactly this because it descends
\* only through blocks it carries, and it stops at the full backup's blocks.
IncCarried == Reach(IncHeads) \ FullCarried

\* The CIDs the chain holds: what both parent files list together. This is the
\* whole of "old" - not just the immediate parent's list, so a block the full
\* backup carried but the incremental did not carry again is still old.
ChainFiles == FullCarried \cup IncCarried

\* Each backup in the chain is closed under links: every block it holds links
\* only blocks the chain holds. That is what lets the walk stop at an old
\* block: everything below it is old too.
ASSUME \A b \in ChainFiles : Edges(b) \subseteq ChainFiles

\* The heads the document has now, after the merge landed on every branch.
HeadsNow == {"M", "fM"}

\* Every block this backup must carry is reachable from the heads now, so a
\* correct difference exists and the model is about the walk, not a stale
\* chain.
ASSUME Blocks \ ChainFiles \subseteq Reach(HeadsNow)

\* The largest number in a set of priorities.
MaxOf(S) == CHOOSE m \in S : \A x \in S : x <= m

\* The highest priority among the chain incremental's heads. The
\* priority-cutoff bug uses it as a stand-in for "the chain holds this block".
MaxOldPrio == MaxOf({Prio(h) : h \in IncHeads})

\* The priority-inversion input this model exists for: the peer block CD and
\* its field block sit at their parents' level, not above it, because a peer
\* merge stores the priority the peer sent. A walk that ordered blocks by
\* priority would misjudge exactly these.
ASSUME /\ Prio("CD") <= Prio("CA")
       /\ Prio("fD") <= Prio("fA")

\* The walk bugs the model can plant.
ASSUME WalkBug \in {"none", "stopAtOldHeads", "priorityCutoff"}

VARIABLES
  present, \* the blocks the store holds now
  arrived, \* the late peer block and its field block have arrived
  merged,  \* the merge has landed and the heads moved to it
  heads,   \* the heads the document's DocEntry records for this backup
  phase,   \* "before" this backup runs, "walking" its walk runs, "done" it finished
  queue,   \* the walk's one frontier: blocks it has still to judge
  inc      \* the blocks this backup has carried so far

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ present \subseteq Blocks
  /\ arrived \in BOOLEAN
  /\ merged \in BOOLEAN
  /\ heads \in {{}, HeadsNow}
  /\ phase \in {"before", "walking", "done"}
  /\ queue \subseteq Blocks
  /\ inc \subseteq Blocks

\* The whole state in one tuple, so a step that touches one part can leave the
\* rest alone.
vars == <<present, arrived, merged, heads, phase, queue, inc>>

\* Before this backup runs: the store holds what the chain holds, the late
\* peer block has not arrived, the merge has not landed.
Init ==
  /\ present = ChainFiles    \* the store, as the chain left it
  /\ arrived = FALSE         \* the late peer block has not arrived
  /\ merged = FALSE          \* the merge has not landed
  /\ heads = {}              \* this backup has recorded no heads
  /\ phase = "before"        \* it has not started
  /\ queue = {}              \* its frontier is empty
  /\ inc = {}                \* it has carried nothing

\* The late peer block arrives: it grows on CA, below the chain incremental's
\* heads, at its parent's priority, so it joins no branch the chain captured.
\* Its field block arrives too.
LateArrival ==
  /\ ~arrived                              \* it has not arrived yet
  /\ present' = present \cup {"CD", "fD"}  \* the block and its field block are stored
  /\ arrived' = TRUE
  /\ UNCHANGED <<merged, heads, phase, queue, inc>>

\* The merge lands on top of every branch, the chain's two and the late one,
\* so the document's heads move to it. It waits for the blocks it links, as a
\* merge always waits for its parents.
Merge ==
  /\ arrived                              \* the late block is there
  /\ ~merged                              \* the merge has not landed
  /\ {"CD", "fD"} \subseteq present       \* and its parents are stored
  /\ present' = present \cup {"M", "fM"}  \* the merge block and its field block are stored
  /\ merged' = TRUE
  /\ UNCHANGED <<arrived, heads, phase, queue, inc>>

\* This backup starts: it records the heads the document has now, queues them
\* as the first blocks to judge, and carries nothing yet. The chain's CIDs
\* are not a variable: they are read from the parent files, which are fixed.
Start ==
  /\ merged                               \* the heads have moved
  /\ phase = "before"                     \* this backup has not started
  /\ heads' = HeadsNow                    \* the heads its DocEntry records
  /\ queue' = HeadsNow                    \* its frontier starts at them
  /\ inc' = {}                            \* and it has carried nothing
  /\ phase' = "walking"                   \* its walk runs
  /\ UNCHANGED <<present, arrived, merged>>

\* The walk judges one queued block, one that the store holds. A block the
\* chain's files list is old: it is not carried and the walk does not go on to
\* its parents, which the chain holds too. Any other block is new: it is
\* carried and its parents join the queue. Two planted bugs change this: the
\* cutoff decides old by priority alone, and the stop rule ends the whole walk
\* at the first old block. With WalkBug = "none" this is the contract's walk.
Step(b) ==
  /\ phase = "walking"                    \* the walk runs
  /\ b \in queue                          \* this block is on the frontier
  /\ b \in present                        \* and the store holds it: a walk reads blocks, it cannot invent them
  /\ LET cutoff == WalkBug = "priorityCutoff"               \* the cutoff bug plants itself here
         old == IF cutoff                                   \* the bug decides old by priority alone
                THEN Prio(b) <= MaxOldPrio                   \* at or below the chain's highest head
                ELSE b \in ChainFiles                       \* the contract: the chain's files list it
         stop == WalkBug = "stopAtOldHeads" /\ old          \* the stop bug: one old block ends the walk
         carry == ~old                                      \* a new block is carried
     IN  /\ inc' = IF carry THEN inc \cup {b} ELSE inc      \* carry it, or not
         /\ queue' = IF stop                                \* the bug: the whole walk ends here
                     THEN {}
                     ELSE (queue \ {b})                     \* this block is judged
                          \cup (IF carry THEN Edges(b) \ inc ELSE {}) \* its parents are next
  /\ UNCHANGED <<present, arrived, merged, heads, phase>>

\* The walk has nothing left on the frontier, so this backup is complete: every
\* block the heads reach has been judged and the old ones were not carried.
Finish ==
  /\ phase = "walking"                    \* the walk runs
  /\ queue = {}                           \* and it has nothing left to judge
  /\ phase' = "done"                      \* this backup is complete
  /\ UNCHANGED <<present, arrived, merged, heads, queue, inc>>

\* A finished backup does nothing more.
Done == phase = "done" /\ UNCHANGED vars

\* Every action any actor may take, in any order.
Next ==
  \/ LateArrival                          \* the late peer block arrives
  \/ Merge                                \* the merge lands on every branch
  \/ Start                                \* this backup records its heads
  \/ \E b \in Blocks : Step(b)            \* its walk judges one block
  \/ Finish                               \* it completes
  \/ Done                                 \* a finished backup does nothing more

\* The model: the actions above, in any order, or nothing once they settle.
Spec == Init /\ [][Next]_vars

\* Once this backup is complete, the chain and it together hold every block the
\* document's heads reach now: nothing the document still needs is lost.
INV_ChainComplete ==
  phase = "done" => Reach(heads) \subseteq ChainFiles \cup inc

\* This backup never carries a block the chain already holds.
INV_NoOldResent ==
  inc \cap ChainFiles = {}

\* The walk is exact: this backup carries every block the chain lacks and
\* nothing else, so the increment is neither short (INV_ChainComplete) nor
\* padded.
INV_ExactIncrement ==
  phase = "done" => inc = Blocks \ ChainFiles

\* The walk only ever carries a block the store holds: the archive is made of
\* blocks that arrived, never of ones the walk assumed.
INV_OnlyPresentCarried ==
  inc \subseteq present

====
