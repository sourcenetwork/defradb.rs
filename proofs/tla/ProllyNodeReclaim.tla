---------------------------- MODULE ProllyNodeReclaim ----------------------------
\* The story, in plain words.
\*
\* Who acts: a reclamation worker (`ProllyNodes::mark`,
\* `ProllyNodes::reclaim`, `ReclaimNodes::run` and `mark_from` in
\* crates/engine/storage/src/stores/prolly_nodes/reclaim.rs, `node_keys` in
\* crates/engine/storage/src/stores/prolly_nodes.rs), whose `run_schedule`
\* in crates/engine/storage/src/stores/prolly_nodes/schedule.rs runs one page
\* per period, and the writers that publish trees. Each tree keeps its roots
\* under a key of its own; a publication reads and replaces only its tree's
\* key (`read_roots`), and a sweep reads every tree's key in one prefix scan
\* (`all_roots`). The model's one root stands for the union of all trees'
\* roots: a publication to any tree changes that union.
\*
\* What can happen: a sweep starts by marking every node the live roots name,
\* read from one snapshot, outside any transaction: nothing validates it, so a
\* publication never re-runs it. The sweep keeps those marks for all its
\* pages until it refreshes them. For each page it scans stored node keys and
\* marks, from a fresh snapshot, what newer roots add (`Marks::catch_up`). A
\* page whose every key is marked is done with no transaction. Otherwise, in
\* one short transaction, it reads the live roots, validated, marks the nodes
\* of the roots it has not marked yet (stopping at marked nodes, whose
\* children are marked too), deletes the page's unmarked keys, and keeps the
\* new marks. A page that deletes nothing writes nothing, so a publication
\* does not re-run it.
\* Marks that outgrew their bound are replaced, before a page, by a fresh
\* mark of the live roots (`Marks::is_full`).
\* Meanwhile the writer edits the tree: the
\* edit's puts wait in memory (`ProllyNodes::put`; `collapse` in
\* crates/foundation/prolly/src/tree.rs no longer writes them), and then one
\* transaction writes those nodes and the new root together: the writer's own
\* (`ProllyNodes::publish`) or a caller's, which stages the same writes
\* (`ProllyNodes::publication`, `Publication::stage`,
\* `Publication::write_reachable` and `PreviousTree::contains` in
\* crates/engine/storage/src/stores/prolly_nodes/publish.rs). The writer
\* follows a single path by upper key in each previous tree to prove a
\* subtree is still live. A stored node without that proof is written again
\* and its children are checked too. A sweep can already have deleted one of
\* those children, or it can delete a node after the writer read its bytes.
\*
\* What must never happen: a node the live root names is missing from the
\* store (SweepKeepsLiveRoots), or a page with an unmarked key is skipped
\* without deleting it (NoBadSkip).
\*
\* Each tree's roots use an ordinary key. Regolith refuses a delete whose
\* validated scan of the roots prefix saw any tree's key change or a new
\* tree's key appear. The snapshot mark reads only content-addressed
\* nodes and an unvalidated root list, so it never conflicts. A node write is blind: the later commit wins.
\* Publication keeps already-live subtrees through a validated root-list read.
\* Any other subtree it uses is staged with the new root, even when its bytes
\* already exist in storage. The only bytes it can stage come from its edit
\* or its own snapshot. If neither holds a node it needs, the attempt cannot
\* commit. Here "kept" is already live and "back" is the orphan branch.
\* PutAlone commits staged nodes separately before publishing their root.
EXTENDS Naturals, FiniteSets

\* The guards. Each RED configuration turns one off.
CONSTANTS
  RootsInTxn,        \* the delete transaction reads the live root itself
  ValidateRoots,     \* a root that changed before the commit re-runs the delete
  RemarkNew,         \* the delete transaction marks the roots it read that the sweep has not marked
  PublishWithNodes,  \* the root's nodes commit in the transaction that publishes it (`ProllyNodes::publish`)
  OnlyDeleteUnmarked, \* a delete skips every marked node
  ProveReuse,         \* only a matching path from a previous live root lets the writer skip a subtree
  RestageStored,     \* write unproven nodes whose bytes came from storage
  AbortMissing,      \* stop when an unproven node's bytes cannot be read
  SkipOnlyMarked,    \* a page is skipped only when every key on it is marked
  EditHasDetail      \* whether the edit has the abandoned branch's leaf

\* The old tree reaches "kept" through "branch". The new tree reaches it
\* directly and also names "back", an abandoned branch with its own child.
\* "junk" is a stored node no root ever names, so a page that caught up on
\* the new root still has something to delete.
Nodes == {"old", "new", "branch", "kept", "shared", "gone", "back", "detail", "junk"}
\* The two published roots.
Roots == {"old", "new"}
\* Each branch's direct children, as recorded in its immutable bytes.
Children ==
  [n \in Nodes |->
    \* The old root has another branch that goes away.
    CASE n = "old" -> {"branch", "gone"}
    \* The new root is shorter and includes the abandoned branch.
      [] n = "new" -> {"kept", "back"}
    \* The old branch contains the subtree shared with the new tree.
      [] n = "branch" -> {"kept"}
    \* A shared subtree includes its own leaf.
      [] n = "kept" -> {"shared"}
    \* The abandoned branch is stored, but its child may be missing.
      [] n = "back" -> {"detail"}
    \* The other nodes have no children.
      [] OTHER -> {}]
\* The largest key under each node. Siblings have distinct upper keys.
Upper == [n \in Nodes |-> IF n \in {"branch", "kept", "shared"} THEN 1 ELSE 2]
\* Levels tell the search when it has descended far enough. "gone" stands
\* for an unrelated subtree whose internal links are outside the model.
Level == [n \in Nodes |->
  \* The old root is one level taller than its replacement.
  CASE n = "old" -> 3
    \* The new root and the old root's children sit at level two.
    [] n \in {"new", "branch", "gone"} -> 2
    \* The shared and abandoned branches sit above the leaves.
    [] n \in {"kept", "back"} -> 1
    \* A leaf sits at level zero.
    [] OTHER -> 0]
\* The writer has bytes for the new root and may also have the abandoned
\* branch's child. It must read the branch itself from storage.
Wrote == {"new"} \cup (IF EditHasDetail THEN {"detail"} ELSE {})

\* Follow the first child whose upper key covers the candidate's key.
RECURSIVE OnPath(_, _)
OnPath(from, target) ==
  \* An equal hash proves reachability right here.
  IF from = target THEN TRUE
  \* An unequal hash at or below the target level is a miss.
  ELSE IF Level[from] <= Level[target] THEN FALSE
  \* Otherwise collect the children whose ranges could cover the key.
  ELSE LET eligible == {c \in Children[from] : Upper[target] <= Upper[c]}
       \* No child covers the key, so this path cannot prove reuse.
       IN IF eligible = {} THEN FALSE
          \* Only the child with the smallest covering upper key owns the key.
          ELSE LET child == CHOOSE c \in eligible :
                              \A e \in eligible : Upper[c] <= Upper[e]
               \* Continue along that one link.
               IN OnPath(child, target)

\* Compute the nodes the new tree needs written, stopping at proven matches.
RECURSIVE NeedsWrites(_, _, _)
NeedsWrites(fringe, previous, snapshot) ==
  \* An empty fringe adds nothing.
  IF fringe = {} THEN {}
  \* Handle one node and then the rest.
  ELSE LET n == CHOOSE x \in fringe : TRUE
           \* Search from each previous root, never from a stored orphan.
           live == \E r \in previous : OnPath(r, n)
           \* The broken version trusts that stored bytes alone prove reuse.
           reuse == live \/ (~ProveReuse /\ n \in snapshot \ Wrote)
           \* An unproven node needs both its bytes and its children checked.
           rest == (fringe \ {n}) \cup (IF reuse THEN {} ELSE Children[n])
       \* Skip an entire proven subtree, otherwise add the node to the writes.
       IN (IF reuse THEN {} ELSE {n}) \cup NeedsWrites(rest, previous, snapshot)

\* The nodes reachable from `frontier` that the walk finds outside `marked`,
\* added to `found`: it stops at a marked node, because a marked node's
\* children are marked too (MarksClosed), so nothing new lies below it.
RECURSIVE Unmarked(_, _, _)
Unmarked(frontier, marked, found) ==
  \* Nothing left to visit: the walk found all it will.
  IF frontier = {} THEN found
  \* Take one node from the frontier.
  ELSE LET n == CHOOSE m \in frontier : TRUE
       \* A marked or already found node adds nothing and is not opened.
       IN IF n \in marked \cup found THEN Unmarked(frontier \ {n}, marked, found)
          \* A new node is found, and its children join the frontier.
          ELSE Unmarked((frontier \ {n}) \cup Children[n], marked, found \cup {n})

\* Every node reachable from `frontier`, the frontier included.
RECURSIVE Closure(_)
Closure(frontier) ==
  \* Nothing left to visit: nothing more is reachable.
  IF frontier = {} THEN {}
  \* Otherwise take one node, keep it, and visit the rest and its children.
  ELSE LET n == CHOOSE m \in frontier : TRUE
       IN {n} \cup Closure((frontier \ {n}) \cup Children[n])

VARIABLES
  stored,    \* the node keys regolith holds
  liveRoots, \* the roots published, as the root keys hold them
  pending,   \* the new root's nodes the writer put, waiting in its memory
  held,      \* keys whose bytes the publication snapshot made available, wrapped in a set that is empty before it reads
  written,   \* the new root's nodes the writer committed on their own
  phase,     \* the worker: "idle" (no sweep), "marked" (a sweep between pages), "scanned" (has a page) or "running" (in its transaction)
  page,      \* the keys the page scan found
  markRoots, \* the roots the sweep's snapshot held when it marked
  marks,     \* the nodes the sweep keeps: what its snapshot's roots name, plus what its pages marked since
  txnRoots,  \* the roots the running transaction read and marks from
  badSkip    \* whether a page was skipped while one of its keys was not marked

\* Every variable, for the steps that leave some unchanged.
vars == <<stored, liveRoots, pending, held, written, phase, page, markRoots, marks, txnRoots, badSkip>>

\* Each variable holds the kind of value it should.
TypeOK ==
  \* The store holds node names.
  /\ stored \subseteq Nodes
  \* The live roots are roots.
  /\ liveRoots \subseteq Roots
  \* The writer has either not taken its snapshot or can read these node bytes.
  /\ held \in SUBSET (SUBSET Nodes) /\ Cardinality(held) <= 1
  \* The writer only writes the new root's nodes.
  /\ written \subseteq Wrote
  \* The writer only puts the new root's nodes.
  /\ pending \subseteq Wrote
  \* The worker is in one of its four states.
  /\ phase \in {"idle", "marked", "scanned", "running"}
  \* A page is a set of node names.
  /\ page \subseteq Nodes
  \* The roots seen by the snapshot are roots.
  /\ markRoots \subseteq Roots
  \* The marks are node names.
  /\ marks \subseteq Nodes
  \* The roots the transaction read are roots.
  /\ txnRoots \subseteq Roots
  \* A bad skip is either seen or not.
  /\ badSkip \in BOOLEAN

\* The start: the old tree is stored and live, "back" and "junk" are
\* leftovers no root names, and the new root does not exist yet.
Init ==
  \* The old tree, the leftover branch, whose child is absent, and the junk.
  /\ stored = {"old", "branch", "kept", "shared", "gone", "back", "junk"}
  \* Only the old root is published.
  /\ liveRoots = {"old"}
  \* The writer has put nothing.
  /\ pending = {}
  \* The writer has not read a publication snapshot.
  /\ held = {}
  \* The writer has written nothing.
  /\ written = {}
  \* The worker has not started.
  /\ phase = "idle"
  \* It has no page.
  /\ page = {}
  \* It has seen no roots.
  /\ markRoots = {}
  \* It has marked nothing.
  /\ marks = {}
  \* Its transaction has read no roots.
  /\ txnRoots = {}
  \* No page has been skipped yet.
  /\ badSkip = FALSE

\* The planted bug of the PutAlone configuration: the writer commits one node
\* of the new root in a transaction of its own, before the root, as the old
\* flush at the end of every tree edit did.
PutAlone(n) ==
  \* Only when the guard is off.
  /\ ~PublishWithNodes
  \* The new root is not published yet.
  /\ liveRoots = {"old"}
  \* It is a node the edit put, not yet written.
  /\ n \in pending \ written
  \* The blind put lands: the store holds the node, whether it did or not.
  /\ stored' = stored \cup {n}
  \* The writer remembers it wrote it.
  /\ written' = written \cup {n}
  \* Nothing else changes.
  /\ UNCHANGED <<liveRoots, pending, held, phase, page, markRoots, marks, txnRoots, badSkip>>

\* The writer's edit puts one node of the new root (`ProllyNodes::put`): it
\* waits in memory, so the store and every page see nothing of it.
Put(n) ==
  \* The new root is not published yet.
  /\ liveRoots = {"old"}
  \* It is a node of the new root, not yet put.
  /\ n \in Wrote \ pending
  \* It waits in the writer's memory.
  /\ pending' = pending \cup {n}
  \* Nothing else changes: the store holds nothing new.
  /\ UNCHANGED <<stored, liveRoots, held, written, phase, page, markRoots, marks, txnRoots, badSkip>>

\* Publication starts after the edit and uses the node bytes in its snapshot.
ReadForPublish ==
  \* Only the transactional writer uses a snapshot.
  /\ PublishWithNodes
  \* The writer has not published or started an attempt.
  /\ liveRoots = {"old"} /\ held = {}
  \* The edit has buffered all the bytes it produced.
  /\ pending = Wrote
  \* A later sweep cannot take away bytes the writer read in its snapshot.
  /\ held' = {stored}
  \* Reading changes no other state.
  /\ UNCHANGED <<stored, liveRoots, pending, written, phase, page, markRoots, marks, txnRoots, badSkip>>

\* The writer publishes the new root (`ProllyNodes::publish`).
Publish ==
  \* Once: only while the old root is the live one.
  /\ liveRoots = {"old"}
  \* The edit is done: every node produced by the edit was put.
  /\ pending = Wrote
  \* With the guard, the same commit writes the new root's nodes.
  /\ IF PublishWithNodes
       \* A sweep may have committed since this snapshot was taken.
       THEN /\ held # {}
            /\ LET needed == NeedsWrites({"new"}, liveRoots, UNION held)
                   \* A writer has bytes only from its edit or its snapshot.
                   available == pending \cup UNION held
                   \* Only stage bytes the writer actually holds.
                   stage == IF RestageStored THEN available ELSE pending
               IN /\ AbortMissing => needed \subseteq available
                  \* With the missing-node guard off, absent bytes stay absent.
                  /\ stored' = stored \cup (needed \cap stage)
       \* Without it, the nodes were written before, and may be gone by now.
       ELSE written = Wrote /\ stored' = stored
  \* The root key now names the new root.
  /\ liveRoots' = {"new"}
  \* Nothing else changes.
  /\ UNCHANGED <<pending, held, written, phase, page, markRoots, marks, txnRoots, badSkip>>

\* A sweep starts: it marks every node the live roots name, read from one
\* snapshot outside any transaction (`ProllyNodes::mark`). Nothing validates
\* it, so no later publication re-runs it.
Mark ==
  \* No sweep is under way.
  /\ phase = "idle"
  \* The roots as the snapshot holds them.
  /\ markRoots' = liveRoots
  \* Every node they name: the snapshot holds them all (SweepKeepsLiveRoots).
  /\ marks' = Closure(liveRoots)
  \* The sweep goes on to its pages.
  /\ phase' = "marked"
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, page, txnRoots, badSkip>>

\* A sweep ends after any page and drops its marks; the next one marks
\* afresh (`run_schedule`, once a page reaches the end of `t`).
EndSweep ==
  \* The sweep is between pages.
  /\ phase = "marked"
  \* No sweep is under way.
  /\ phase' = "idle"
  \* Its marks and roots are dropped.
  /\ marks' = {} /\ markRoots' = {}
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, page, txnRoots, badSkip>>

\* Before a page's transaction, the sweep marks from a fresh snapshot what
\* the live roots reach and its marks lack (`Marks::catch_up`). Like the
\* sweep's first mark, it reads outside any transaction and only adds keeps.
CatchUp ==
  \* The sweep is between pages, or has its page and no transaction running.
  /\ phase \in {"marked", "scanned"}
  \* The marks gain what the roots, as they are now, add.
  /\ marks' = marks \cup Unmarked(liveRoots, marks, {})
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, phase, page, markRoots, txnRoots, badSkip>>

\* Marks that outgrew their bound are dropped and the live roots marked again
\* from a fresh snapshot, before the page's catch-up (`Marks::is_full` and
\* `ProllyNodes::mark` in `reclaim_with_roots`). Any number of times: the
\* model leaves the bound itself to the Rust test.
MarkAgain ==
  \* The sweep is between pages, or has its page and no transaction running.
  /\ phase \in {"marked", "scanned"}
  \* The roots as the fresh snapshot holds them.
  /\ markRoots' = liveRoots
  \* Only what they name: the marks of replaced roots are gone.
  /\ marks' = Closure(liveRoots)
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, phase, page, txnRoots, badSkip>>

\* The worker scans one page of stored keys (`node_keys`).
Scan ==
  \* The sweep is between pages.
  /\ phase = "marked"
  \* The page is any part of what is stored: a page has a bounded size.
  /\ page' \in SUBSET stored
  \* It has a page to decide on.
  /\ phase' = "scanned"
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, markRoots, marks, txnRoots, badSkip>>

\* A page whose every key the sweep already marked runs no delete transaction
\* (`ProllyNodes::reclaim` filters the page to its unmarked keys first).
Skip ==
  \* It has a page and no transaction running.
  /\ phase = "scanned"
  \* Every key on the page is marked, so nothing on it could be deleted. With
  \* the guard off, a page with an unmarked key may be skipped too.
  /\ SkipOnlyMarked => page \subseteq marks
  \* A skip of a page with an unmarked key is recorded as a bad skip.
  /\ badSkip' = (badSkip \/ ~(page \subseteq marks))
  \* The page is done without reading roots or deleting anything.
  /\ phase' = "marked"
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, page, markRoots, marks, txnRoots>>

\* The delete transaction starts, or starts again (`ReclaimNodes::run`).
Begin ==
  \* It has a page and no transaction running.
  /\ phase = "scanned"
  \* With the guard it reads the roots now; without it, it uses the roots the
  \* sweep marked from.
  /\ txnRoots' = IF RootsInTxn THEN liveRoots ELSE markRoots
  \* The transaction is running.
  /\ phase' = "running"
  \* Nothing else changes.
  /\ UNCHANGED <<stored, liveRoots, pending, held, written, page, markRoots, marks, badSkip>>

\* The nodes the transaction marks on top of the sweep's marks: those the
\* roots it read name and the sweep has not marked (`mark_from`). With the
\* guard off it marks nothing new.
Remarked == IF RemarkNew THEN Unmarked(txnRoots, marks, {}) ELSE {}

\* The keys the transaction deletes: the page without the marked nodes, or,
\* with the guard off, the whole page.
Doomed == IF OnlyDeleteUnmarked THEN page \ (marks \cup Remarked) ELSE page

\* The roots the transaction read have changed since it read them.
RootsChanged == RootsInTxn /\ ValidateRoots /\ txnRoots # liveRoots

\* The delete transaction tries to commit.
Commit ==
  \* It is running.
  /\ phase = "running"
  \* A root was published since the read and the page stages deletes: regolith
  \* refuses the commit. A page that deletes nothing writes nothing, so its
  \* read is not validated and it commits at its snapshot.
  /\ IF RootsChanged /\ Doomed # {}
       \* Nothing is deleted or marked, and the transaction will run again.
       THEN phase' = "scanned" /\ UNCHANGED <<stored, marks, badSkip>>
       \* Otherwise the deletes land (or nothing is deleted), the sweep keeps
       \* the new marks, and the page is done.
       ELSE /\ phase' = "marked"
            /\ stored' = stored \ Doomed
            /\ marks' = marks \cup Remarked
  \* Nothing else changes.
  /\ UNCHANGED <<liveRoots, pending, held, written, page, markRoots, txnRoots, badSkip>>

\* One step of the writer or of the worker.
Next ==
  \* The writer's edit puts a node in memory.
  \/ \E n \in Nodes : Put(n)
  \* The writer commits a node on its own (only with the guard off).
  \/ \E n \in Nodes : PutAlone(n)
  \* The writer takes a snapshot before staging nodes.
  \/ ReadForPublish
  \* The writer publishes the new root if its attempt can finish.
  \/ Publish
  \* A sweep marks from a snapshot.
  \/ Mark
  \* A sweep ends between pages.
  \/ EndSweep
  \* The sweep marks what newer roots add, outside any transaction.
  \/ CatchUp
  \* The worker passes over a page with nothing unmarked on it.
  \/ Skip
  \* The sweep's marks outgrew their bound and are marked again.
  \/ MarkAgain
  \* The worker scans a page.
  \/ Scan
  \* The worker starts its delete transaction.
  \/ Begin
  \* The worker's delete transaction commits or is refused.
  \/ Commit

\* The system starts at Init and takes Next steps.
Spec == Init /\ [][Next]_vars

\* Every node a live root names is stored.
SweepKeepsLiveRoots == Closure(liveRoots) \subseteq stored

\* A marked node's children are marked too, so a walk may stop at one.
MarksClosed == \A n \in marks : Children[n] \subseteq marks

\* A page is never skipped while one of its keys is unmarked.
NoBadSkip == ~badSkip

\* Every variable keeps its kind of value.
TypeHolds == TypeOK
================================================================================
