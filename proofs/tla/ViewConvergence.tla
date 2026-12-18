---- MODULE ViewConvergence ----
\* THE STORY. One view group is shared by several nodes. Some nodes hold the
\* group's two source documents and maintain the view (maintainers); at least
\* one holds only view data (a view-only peer). Maintainers write the source
\* documents, concurrently, and replicate those writes to the maintainers they
\* are linked to, as document DAGs. After a source change a maintainer drains
\* its owed work for the group: it builds the member root its documents give
\* now (one leaf per member: the docID and a hash of the values the view
\* reads, here the read value itself) and writes a group version for it, or
\* reuses a head that already has that root. Every group version a node writes
\* reaches every other node in the end (push or pull; the transport is
\* abstracted to eventual delivery), and a node that receives one admits it
\* beside, or in place of, the heads it holds.
\*
\* Several rules keep the nodes agreeing on what they serve:
\* * the head-choice rule: a group with several heads serves the one with the
\*   higher priority, then the greater CID compared as binary bytes;
\* * whichever version exists first is used: a drain whose root matches a
\*   current head reuses it (never an older ancestor) instead of running the
\*   query and lens;
\* * equivalent heads (equal member roots) need no merge and stay side by
\*   side, and do not count as split;
\* * a head covered by another head's history is removed from the heads;
\* * a new version lists a head as a parent only if, for every member whose
\*   leaf differs, the node holds a version of that document whose read value
\*   equals the head's leaf (the hash-match precondition); when it can list
\*   none, it follows the version it last wrote or reused; the split stays;
\* * a node set to ReExecute that holds competing heads fetches the source
\*   versions that differ from peers it may fetch from, then merges them by
\*   running the view again (its drain); a node set to Off never fetches.
\*
\* The group may be the whole of an All-scope view (Scope "All"). Then a
\* source write never reruns it: only a refresh does, and owed[n] means a
\* refresh is still to come after node n's documents changed. Admitting a
\* received version owes nothing (#3647 option a): the node serves whichever
\* head wins, without running the view. A user may also refresh any group at
\* any time, with nothing owed (RefreshRule), on maintainers of either scope.
\*
\* A refresh writes nothing when a current head's history, the head included,
\* already has a version with the root the node's documents give: that
\* version's writer held every write the node holds, so the node has nothing
\* to add (the same reason as fix 6 below).
\*
\* WHAT MUST NEVER HAPPEN. Once writes stop and everything is delivered and
\* drained, two nodes serve different heads (Convergence); a node that holds
\* every source write serves something other than the view over the merged
\* sources (MergedOutput); a version lists a head whose values its writer
\* never held (MergeRanEveryHead); equivalent heads count as split
\* (EquivalentNotSplit); a covered head is kept beside the head covering it
\* (CoveredNeverKept); the settled nodes serve an output that is not the
\* merged one while no node shows a split (SplitVisible). And once source
\* writes stop, nodes go on writing versions to each other and never settle
\* (PROP_Settles), or a path is cut short by the priority bound with a drain
\* still owed, so the settled checks never see it (PrioBoundUnreached).
\*
\* DESIGN ERRORS THIS MODEL FOUND. #3647 as first written failed four ways; each
\* old rule is a RED configuration and its fix the GREEN switch value.
\* 1. Admission (AdmitDrains). Admitting a received version owes nothing. A
\*    maintainer whose own write took the group back to the current head's
\*    root writes nothing, then admits a descendant of that head made from
\*    another node's older write, and serves it for good though it holds every
\*    write. Fix: admitting a version that leaves a head whose root differs
\*    from the maintainer's own owes the group a drain.
\* 2. Stale heads (StaleRule). A maintainer drops a stale head from its head
\*    key and writes nothing. A view-only peer cannot check staleness, keeps
\*    the head, and serves it whenever it wins the head-choice rule. Fix: the
\*    maintainer writes a merge over every competing head it can list, with
\*    the matching head's root and items (no query or lens runs). The
\*    precondition below is the whole staleness test: a head the maintainer
\*    can list names only writes it has applied, so a head with its current
\*    root already reflects them. Nothing compares two heads' members.
\* 3. Covered heads (CoverRule). "A head whose root equals an ancestor's of
\*    another head" depends on arrival order: the same head is removed on a
\*    node that received it beside an older head and kept on one that
\*    received it beside that head's descendant, so two nodes hold different
\*    head sets and serve different heads. Fix ("Branch", now in #3647): the
\*    covered head's parents must also be that ancestor or its ancestors (it
\*    forked off the covering line, as G2' does, or repeats the ancestor's
\*    members on it, as a merge written by a node missing that ancestor's
\*    history does), and the covering head must beat the covered one in head
\*    choice. Without that guard, such a merge that ties the covering head and
\*    wins on CID, the head every node serves, is removed (Red_CoverNoBeats
\*    fails ServedStays).
\* 4. The precondition (MatchRule). Checking only members whose leaves differ
\*    between competing heads lets a group with one head be listed always, so
\*    a version claims a merge of values its writer never held. With fixes 1-3
\*    nothing visible follows within these bounds, but #3647 itself says such
\*    a version must not be written. Fix ("AllMembers"): check every member
\*    whose leaf differs between the head and the root being written.
\*
\* 5. The leaf (LeafRule). A leaf that hashes a member's read values lets a
\*    maintainer list a head whose values it holds from different writes: a
\*    field written back to a value another maintainer held, or two counters
\*    each incremented once. The merge claims writes its writer never saw,
\*    and every node serves an output that is not the merged one with no
\*    split shown (Red_ValueLeaf, Red_CounterEqualRootsHideSplit). Fix
\*    ("Heads"): the leaf hashes the head CIDs of the fields the view reads,
\*    so equal leaves mean the same writes, a root never comes back, and the
\*    precondition asks for exactly the writes a head names. As in the write
\*    path, an update that leaves a value as it is writes no block.
\* 6. What admission owes (AdmitRule). Fix 1, worded as "any head whose root
\*    differs", makes a maintainer that holds fewer writes than a head write
\*    its own older state over it, and two maintainers then write versions
\*    to each other without end once writes stop (Red_AdmitAnyRoot). Fix
\*    ("Included"): no drain is owed for a head whose history already has a
\*    version with the maintainer's own root, since that head's writer held
\*    the maintainer's writes. This is exact only under "Heads".
\*    Fix 8 below now stops this too, as the drain owed writes nothing; the
\*    exception stays to spare a drain whose answer is already known.
\*    Red_AdmitAnyRoot removes both; Red_AdmitKnownRoot removes the exception
\*    alone and fails AdmissionOwesOnlyUnknown. An All-scope view's admission
\*    owes nothing at all; Red_AllScopeAdmits makes it owe a drain and fails
\*    AllScopeAdmissionOwesNothing.
\*
\* 7. A refresh (RefreshRule). A refresh that always writes its own version
\*    lets a maintainer holding fewer writes than the head it serves write its
\*    older state over that head with nothing new: the new version forks off
\*    the node's own last version, ties the merged head on priority, and wins
\*    on CID, so every node serves an output missing writes a maintainer holds
\*    (Red_RefreshOverwrites). Fix ("Included"): a refresh whose root is
\*    already in a current head's history writes nothing.
\*
\* 8. A late drain (DrainRule). A drain owed before a head that already
\*    includes the maintainer's changes arrived writes the maintainer's older
\*    members again on its last version. That version ties the head and can
\*    win on CID, so every node serves output missing a change for a round
\*    trip (Red_LateDrain). Fix ("Included"): the drain writes nothing when a
\*    current head's history already has its root, as a refresh does.
\*
\* Under head-hash leaves the cases behind fixes 1 and 3 do not arise within
\* these bounds, since they need a root to come back; their REDs run under
\* the value leaf, and both guards stay in the design.
\*
\* WHAT THIS MODEL LEAVES OUT. One group, one view definition (rebuilds and
\* parents across definitions are ViewGeneration's and ViewGroupState's),
\* no source history GC, every header delivered (a node can always walk a
\* head's history) except on the nodes of ShortWalk, which never get the
\* versions of HolePrio, and transactions as atomic steps (ViewGroupState checks
\* the head key under concurrent attempts).
\*
\* RUST CORRESPONDENCE. The code is planned (#3647 stage 2); today a view is a
\* cache rebuilt whole by crates/database/db/src/view/ops.rs DB::build_view_cache,
\* and documents merge through crates/database/db/src/merge/ (whose
\* LWW rule is crates/building-blocks/crdt/src/field/lww.rs LwwField).
\* Planned, in the db crate's view module (files not created yet, so named
\* by module path): view::group::heads choose_head (the head-choice rule),
\* covered_heads (the covered-head rule) and mergeable_parents (the
\* hash-match precondition); view::group::drain drain_group (the drain, with
\* "whichever version exists first"); view::group::admit admit_version (the
\* admission of a received version, and the drain it owes);
\* view::group::reexecute (the fetch for ReExecute); view::refresh
\* refresh_view (a user's refresh, the only run of an All-scope view).
EXTENDS Integers, FiniteSets

\* The nodes taking part.
CONSTANTS Nodes
\* The nodes that hold the source documents and maintain the view; the rest are view-only peers.
CONSTANTS Maintainers
\* The maintainers whose ViewHeadMerge setting is ReExecute; every other node is Off.
CONSTANTS ReExecuteNodes
\* The nodes that can never get some headers: they are invalid there, or no
\* connected peer can supply them ({} otherwise).
CONSTANTS ShortWalk
\* Which versions those are: the ones with these priorities that another node wrote.
CONSTANTS HolePrio
\* Links a*10+b (a cfg file cannot spell a pair): b receives a's document
\* changes by document replication.
CONSTANTS SourceLinks
\* Links n*10+m: n, set to ReExecute, may fetch source versions from m.
CONSTANTS FetchLinks
\* The link from a to b, as the two constants above spell it.
Link(a, b) == a * 10 + b
\* How many source writes happen in total, so the model is finite.
CONSTANTS MaxWrites
\* No group version is taller than this.
CONSTANTS MaxPrio
\* The values a source write can set.
CONSTANTS Vals
\* The documents' CRDT: "LWW" (the newest write wins) or "Counter" (each write adds one).
CONSTANTS CRDT
\* The bug switches. GREEN sets each to its correct value; each RED breaks one.
\* The nodes that compare CIDs by their string form ({} is correct).
CONSTANTS StringNodes
\* The hash-match precondition: "AllMembers" (the fix), "BetweenHeads" (as
\* written in #3647), or "None" (no precondition at all).
CONSTANTS MatchRule
\* TRUE (correct): a group is split only when its heads' member roots differ.
CONSTANTS SplitByRoots
\* FALSE (correct): "whichever version exists first" matches only current
\* heads; TRUE lets a group that returns to an earlier state reuse an ancestor.
CONSTANTS ReuseAncestor
\* TRUE (the fix): a maintainer that admits a version leaving a head whose
\* root differs from the root its own documents give owes the group a drain;
\* FALSE (as written in #3647): admission owes nothing.
CONSTANTS AdmitDrains
\* Which differing heads admission owes a drain for (with AdmitDrains TRUE):
\* "Included" (the fix), only a head no version of whose history (itself
\* included) has the maintainer's own root; "AnyRoot" (fix 1 as first
\* worded), any head whose root differs from the maintainer's own.
CONSTANTS AdmitRule
\* FALSE (the fix, #3647 option a): admitting a received version of an
\* All-scope view owes nothing; TRUE (RED): it owes a drain as a Single-scope
\* group's admission does.
CONSTANTS AllScopeOwes
\* What a member's leaf hashes: "Heads" (the fix), the head CIDs of the
\* fields the view reads; "Values" (#3647 before), the read values.
CONSTANTS LeafRule
\* "Single": a source write owes the group a drain, which runs by itself.
\* "All": the group is a whole All-scope view; a source write only leaves a
\* refresh to come, and admitting a received version never owes anything.
CONSTANTS Scope
\* Refreshes a user starts at any time, with nothing owed: "None" (no such
\* refresh); "Included" (the fix: a refresh whose root a current head's
\* history already has writes nothing); "Always" (RED: it writes anyway).
CONSTANTS RefreshRule
\* What a drain of a view that is not All scope writes when no head has its
\* root: "Included" (the fix: nothing, when a current head's history already
\* has a version with that root); "Always" (RED: it writes its own version).
CONSTANTS DrainRule
\* "Merge" (#3647 now): a drain whose root matches a head still writes a merge
\* over every competing head it can list (reusing the matching head's items);
\* "Drop" (#3647 as first written): it writes nothing, and a stale head is
\* dropped from the maintainer's head key alone.
CONSTANTS StaleRule
\* Which heads the covered-head rule removes: "Root" (#3647 as first
\* written), a head whose root an ancestor of another head has;
\* "BranchNoBeats", only such a head whose own parents are that ancestor or
\* its ancestors (it forked off the other head's line and reached the same
\* members), without the beats guard (RED); "Branch" (#3647 now), that, and
\* the covering head must beat the covered one in head choice; "None", no head.
CONSTANTS CoverRule

\* heldW[n]: the source writes node n holds (none on a view-only peer).
VARIABLES heldW
\* The id the next source write gets; ids grow, so a later write has a greater id.
VARIABLES nextId
\* held[n]: every group version node n holds (headers are kept for good).
VARIABLES held
\* heads[n]: node n's group head key, the set of its current versions.
VARIABLES heads
\* owed[n]: node n owes the group a drain (a source change it has not run yet).
VARIABLES owed
\* Every group version any node has written, which delivery brings to the rest.
VARIABLES written
\* A ghost record: triples <<version, the writes its writer held when it wrote
\* it, the node that wrote it>>.
VARIABLES ran
\* base[n]: the version maintainer n's member list describes, the one it last
\* wrote or reused: the version a new write of n is computed from.
VARIABLES base

\* All the variables, for stuttering steps.
vars == <<heldW, nextId, held, heads, owed, written, ran, base>>

\* The group's two members.
Docs == {1, 2}

\* ---- Source documents ----
\* The writes of document d in a set of writes.
DocW(S, d) == {w \in S : w.d = d}
\* The ids of a set of writes.
Ids(S) == {w.id : w \in S}
\* The read value of a document state made of the writes C: under LWW the
\* newest write's value (0 before any write); under Counter how many there are.
StateOf(C) == IF CRDT = "Counter" THEN Cardinality(C)
              ELSE IF C = {} THEN 0
              ELSE (CHOOSE w \in C : \A u \in C : u.id <= w.id).val
\* The versions of document d a node holds: every set of its writes that
\* holds each write's own history (a version is a state of the document's DAG,
\* one head or several; the empty set is the document as created).
Cuts(S, d) == {C \in SUBSET DocW(S, d) : \A w \in C : w.deps \subseteq Ids(C)}
\* The writes of a document state that no other write in it follows: its heads.
Frontier(C) == {w \in C : ~\E u \in C : w.id \in u.deps}
\* A member's leaf for document state C. Under "Heads" (#3647 now) it stands
\* for the hash of the head CIDs of the fields the view reads: here a number
\* naming exactly which writes are the heads (a bit per write id), 0 for the
\* document as created. Under "Values" (#3647 before) it is the read value.
LeafOf(C) == IF LeafRule = "Heads"
             \* Writes are numbered 1 to 4 at most (MaxWrites), so a bit each.
             THEN LET F == Ids(Frontier(C))
                  IN (IF 1 \in F THEN 2 ELSE 0) + (IF 2 \in F THEN 4 ELSE 0)
                     + (IF 3 \in F THEN 8 ELSE 0) + (IF 4 \in F THEN 16 ELSE 0)
             ELSE StateOf(C)
\* A node holding writes S holds a version of d whose leaf is x: under
\* "Heads", it holds (applied) exactly the writes the leaf names, with their
\* history; under "Values", any version with that read value.
LeafHeld(S, d, x) == \E C \in Cuts(S, d) : LeafOf(C) = x
\* The member root the writes S give now: one leaf per member.
RootOf(S) == [d \in Docs |-> LeafOf(DocW(S, d))]
\* Node n's current member root.
Cur(n) == RootOf(heldW[n])
\* Every source write made anywhere (each stays held by its writer).
AllW == UNION {heldW[n] : n \in Nodes}
\* The view over the merged sources: the root every write together gives.
MergedRoot == RootOf(AllW)

\* ---- Group versions and their CIDs ----
\* A version is its content: its member root and its parents (versions
\* themselves). Equal content is the same version, as equal bytes are the same CID.
\* Its priority: 1 for a root, else one more than its tallest parent.
RECURSIVE Prio(_)
\* A version with no parents has priority 1; otherwise one above its highest parent.
Prio(v) == IF v.par = {} THEN 1
           ELSE 1 + (CHOOSE m \in {Prio(p) : p \in v.par} :
                        \A k \in {Prio(p) : p \in v.par} : m >= k)
\* Version v's header is one node n can never get.
Hole(n, v) == n \in ShortWalk /\ Prio(v) \in HolePrio /\ v \notin held[n]
\* Every version a version descends from.
RECURSIVE Anc(_)
\* Its parents, and each parent's own ancestors.
Anc(v) == v.par \cup UNION {Anc(p) : p \in v.par}
\* The ancestors node n's walk finds for v: the parents each header names, and
\* on through every header n can read; it ends at one n can never get.
RECURSIVE AncAt(_, _)
\* A parent n holds, or can get, is walked through; a hole is only named.
AncAt(n, v) == v.par \cup UNION {AncAt(n, p) : p \in {q \in v.par : ~Hole(n, q)}}
\* Every ancestor node n finds of any version in a set.
AncSet(n, H) == UNION {AncAt(n, h) : h \in H}
\* A stand-in for the CID's binary bytes: a 20-bit number (four base32
\* symbols) mixed from the content.
RECURSIVE Hash(_), SumHash(_)
\* Mix the two leaves and the parents' own hashes, then keep 20 bits.
Hash(v) == (v.root[1] * 389 + v.root[2] * 9973 + (SumHash(v.par) % 1048576) * 1021 + 5) % 1048576
\* The sum of the hashes of a set of versions (order does not matter in a sum).
SumHash(S) == IF S = {} THEN 0
              ELSE LET x == CHOOSE y \in S : TRUE IN Hash(x) + SumHash(S \ {x})
\* A base32 symbol's ASCII rank: digits 2-7 (symbols 26..31) sort before letters in ASCII.
Ascii(s) == IF s >= 26 THEN s - 26 ELSE s + 6
\* The stand-in CID's four symbols, compared as its string form compares them.
StrKey(h) == Ascii((h \div 32768) % 32) * 32768 + Ascii((h \div 1024) % 32) * 1024
             + Ascii((h \div 32) % 32) * 32 + Ascii(h % 32)
\* The key a node orders CIDs by: the bytes (correct) or the string form.
Key(v, mode) == IF mode = "Binary" THEN Hash(v) ELSE StrKey(Hash(v))
\* w beats x: a higher priority, or an equal one and a greater CID key.
Beats(w, x, mode) == \/ Prio(w) > Prio(x)
                     \/ (Prio(w) = Prio(x) /\ Key(w, mode) > Key(x, mode))
\* The heads that beat every other head under a mode.
Best(H, mode) == {w \in H : \A x \in H \ {w} : Beats(w, x, mode)}
\* The head-choice rule: the head that beats every other.
Winner(H, mode) == CHOOSE w \in Best(H, mode) : TRUE
\* How node n compares CIDs.
ModeOf(n) == IF n \in StringNodes THEN "String" ELSE "Binary"
\* The head node n serves, its view items as a whole.
Served(n) == Winner(heads[n], ModeOf(n))

\* ---- Split, equivalent and covered heads ----
\* Truly split: the heads name different member roots.
TrulySplit(H) == Cardinality({h.root : h \in H}) > 1
\* What the node counts as split (the RED switch counts any two heads).
Judged(H) == IF SplitByRoots THEN TrulySplit(H) ELSE Cardinality(H) > 1
\* The members whose leaves differ between some two heads.
DiffDocs(H) == {d \in Docs : \E a, b \in H : a.root[d] # b.root[d]}
\* o covers h on node n, under each rule. "Branch" (#3647 now): o beats h in head
\* choice, and a strict ancestor a of o has h's root while every parent of h
\* is a itself or an ancestor of a. A parent equal to a counts: h may repeat
\* a's members on a (a merge by a node missing a's history does), and then h
\* can tie o in priority and win on CID, which is what the beats guard is for. "BranchNoBeats": the same
\* without the beats guard (RED). "Root" (#3647 before): different roots, and
\* any ancestor of o has h's root.
CovBy(n, h, o, rule) ==
  /\ o # h
  \* Under "Branch" the covering head must win the head choice over h.
  /\ rule = "Branch" => Beats(o, h, "Binary")
  \* The oldest rule compares only heads whose roots differ.
  /\ rule = "Root" => o.root # h.root
  \* An ancestor a of o has h's root, and (except under "Root") every parent
  \* of h is a itself or below it: h forked off o's line at or before a.
  /\ \E a \in AncAt(n, o) : /\ a.root = h.root
                            /\ rule # "Root" => h.par \subseteq ({a} \cup AncAt(n, a))
\* o covers h under the rule this node runs.
Cov(n, h, o) == CovBy(n, h, o, CoverRule)
\* The heads removed by the covered-head rule, against the head set as it
\* stands: covered by a head they do not cover in turn (two heads that cover
\* each other both stay; under "Branch" the beats guard rules that out).
CoveredOut(n, H) == {h \in H : \E o \in H : Cov(n, h, o) /\ ~Cov(n, o, h)}
\* The head set after the covered-head rule.
Normalize(n, H) == IF CoverRule # "None" THEN H \ CoveredOut(n, H) ELSE H
\* Admitting a version v: a version already in the history changes nothing;
\* otherwise it replaces the heads it descends from and stands beside the rest.
Adopted(n, H, v) == IF v \in H \cup AncSet(n, H) THEN H
                    ELSE {h \in H : h \notin AncAt(n, v)} \cup {v}

\* ---- The hash-match precondition ----
\* Node writes S may list head h as a parent of a version with root r.
CanList(S, H, h, r) ==
  CASE MatchRule = "AllMembers" ->
         \A d \in Docs : h.root[d] # r[d] => LeafHeld(S, d, h.root[d])
    [] MatchRule = "BetweenHeads" ->
         \A d \in DiffDocs(H) : LeafHeld(S, d, h.root[d])
    [] MatchRule = "None" -> TRUE
\* The heads a new version with root r lists as parents.
Parents(S, H, r) == {h \in H : CanList(S, H, h, r)}
\* A version with root r over parents P.
V(r, P) == [root |-> r, par |-> P]

\* ---- Actions ----
\* Node n records version v it wrote: held, delivered later to the rest,
\* adopted into its own heads, and noted with the writes it held.
Record(n, v) ==
  /\ Prio(v) <= MaxPrio
  /\ written' = written \cup {v}
  /\ held' = [held EXCEPT ![n] = @ \cup {v} \cup Anc(v)]
  /\ heads' = [heads EXCEPT ![n] = Normalize(n, Adopted(n, @, v))]
  /\ ran' = ran \cup {<<v, heldW[n], n>>}
  /\ base' = [base EXCEPT ![n] = v]

\* A maintainer writes source document d with value x; the group is owed a drain.
SourceWrite(n, d, x) ==
  /\ n \in Maintainers
  /\ nextId <= MaxWrites
  \* Under "Heads", as in the write path, an update that leaves a field's
  \* value as it is writes no block (a counter's write always changes it).
  /\ LeafRule = "Heads" /\ CRDT = "LWW" => x # StateOf(DocW(heldW[n], d))
  /\ heldW' = [heldW EXCEPT ![n] = @ \cup
                 {[d |-> d, id |-> nextId, val |-> x, deps |-> Ids(DocW(@, d))]}]
  /\ nextId' = nextId + 1
  /\ owed' = [owed EXCEPT ![n] = TRUE]
  /\ UNCHANGED <<held, heads, written, ran, base>>

\* Document replication: b receives every write a holds (with its history).
SyncDoc(a, b) ==
  /\ Link(a, b) \in SourceLinks
  /\ ~(heldW[a] \subseteq heldW[b])
  /\ heldW' = [heldW EXCEPT ![b] = @ \cup heldW[a]]
  /\ owed' = [owed EXCEPT ![b] = TRUE]
  /\ UNCHANGED <<nextId, held, heads, written, ran, base>>

\* ReExecute: n, holding competing heads, fetches from m the versions of a
\* member whose leaves differ between them (the document's DAG to m's head).
Fetch(n, m, d) ==
  /\ n \in ReExecuteNodes
  /\ Link(n, m) \in FetchLinks
  /\ Judged(heads[n])
  /\ d \in DiffDocs(heads[n])
  /\ ~(DocW(heldW[m], d) \subseteq heldW[n])
  /\ heldW' = [heldW EXCEPT ![n] = @ \cup DocW(heldW[m], d)]
  /\ owed' = [owed EXCEPT ![n] = TRUE]
  /\ UNCHANGED <<nextId, held, heads, written, ran, base>>

\* One run of the view on maintainer n (a drain or a refresh): compare the
\* root its documents give with the heads, reuse a match, or write a version
\* over the heads it can list. With covered TRUE, a root that a current
\* head's history already has writes nothing: that head's writer held every
\* write n holds.
Run(n, covered) ==
  LET r == Cur(n)
      H == heads[n]
      S == heldW[n]
      pool == IF ReuseAncestor THEN held[n] ELSE H
      match == {h \in pool : h.root = r}
      P0 == Parents(S, H, r)
      \* It lists exactly the heads it can list; only when it can list none
      \* does it follow the version it last wrote or reused (base[n]).
      P == IF P0 = {} THEN {base[n]} ELSE P0
  IN /\ n \in Maintainers
     /\ owed' = [owed EXCEPT ![n] = FALSE]
     /\ UNCHANGED <<heldW, nextId>>
     /\ IF match \cap H # {}
          \* A head matches: reuse it (no query, no lens). Under the fix a
          \* matchable competing head is merged in by a version with this root.
          THEN IF StaleRule = "Merge" /\ \E h \in P0 : h.root # r
                 THEN Record(n, V(r, P0))
                 ELSE /\ base' = [base EXCEPT ![n] = CHOOSE m \in match \cap H : TRUE]
                      /\ UNCHANGED <<held, heads, written, ran>>
        ELSE IF match # {}
          \* RED: reuse an ancestor, moving the head back in its own history.
          THEN \E m \in match :
                 /\ heads' = [heads EXCEPT ![n] = {m}]
                 /\ base' = [base EXCEPT ![n] = m]
                 /\ UNCHANGED <<held, written, ran>>
        \* Under the refresh fix, a root in a head's history adds nothing.
        ELSE IF covered /\ \E a \in AncSet(n, H) : a.root = r
          THEN UNCHANGED <<held, heads, written, ran, base>>
        \* No match: run the query and lens and write a new version.
        ELSE Record(n, V(r, P))

\* The drain of maintainer n, once something is owed. For an All-scope view
\* this is the refresh that follows a change of n's documents. Under the fix
\* a drain, like a refresh, writes nothing when a current head's history
\* already has its root: a drain owed before such a head arrived would
\* otherwise write n's older members again on n's last version (a late
\* drain), which can tie that head and win on CID.
Drain(n) == /\ owed[n]
            /\ Run(n, IF Scope = "All" THEN RefreshRule # "Always"
                      ELSE DrainRule = "Included")

\* A user's refresh on maintainer n, at any time, with nothing owed.
Refresh(n) == /\ RefreshRule # "None"
              /\ Run(n, RefreshRule = "Included")

\* Delivery: node n admits a version some node wrote. Under the fix, a
\* maintainer left with a head whose root differs from its own owes a drain.
Deliver(n, v) ==
  LET nh == Normalize(n, Adopted(n, heads[n], v))
  IN /\ v \in written \ held[n]
     \* A version whose header n can never get is never admitted there.
     /\ ~Hole(n, v)
     /\ held' = [held EXCEPT ![n] = @ \cup {v} \cup AncAt(n, v)]
     /\ heads' = [heads EXCEPT ![n] = nh]
     \* Under the fix a head whose history already has a version with n's
     \* own root owes nothing: its writer held n's writes (the precondition),
     \* so n has nothing to add. Exact only under "Heads", where a root names
     \* writes and never comes back.
     \* An All-scope view owes nothing on admission (#3647 option a).
     /\ owed' = IF /\ (Scope = "Single" \/ AllScopeOwes) /\ AdmitDrains /\ n \in Maintainers
                   /\ \E h \in nh : /\ h.root # Cur(n)
                                   /\ (AdmitRule = "Included" =>
                                         ~\E a \in {h} \cup AncAt(n, h) : a.root = Cur(n))
                THEN [owed EXCEPT ![n] = TRUE] ELSE owed
     /\ UNCHANGED <<heldW, nextId, written, ran, base>>

\* As first written: a stale head s (n's current state already reflects it, and n
\* holds versions matching every leaf of s) is dropped from n's heads alone.
StaleDropOk(n, s) ==
  /\ StaleRule = "Drop"
  /\ n \in Maintainers
  /\ \E o \in heads[n] : o.root = Cur(n) /\ s.root # o.root
  /\ s \in heads[n]
  /\ \A d \in Docs : LeafHeld(heldW[n], d, s.root[d])
\* The drop itself.
StaleDrop(n) ==
  \E s \in heads[n] :
    /\ StaleDropOk(n, s)
    /\ heads' = [heads EXCEPT ![n] = @ \ {s}]
    /\ UNCHANGED <<heldW, nextId, held, owed, written, ran, base>>

\* The group's first version, a root whose leaves are the documents as created.
G1 == V([d \in Docs |-> 0], {})

\* Every node starts with G1 as its only head and holds no source write.
Init ==
  /\ heldW = [n \in Nodes |-> {}]
  /\ nextId = 1
  /\ held = [n \in Nodes |-> {G1}]
  /\ heads = [n \in Nodes |-> {G1}]
  /\ owed = [n \in Nodes |-> FALSE]
  /\ written = {G1}
  /\ ran = {}
  /\ base = [n \in Nodes |-> G1]

\* Any action, by any node.
Next ==
  \/ \E n \in Nodes, d \in Docs, x \in Vals : SourceWrite(n, d, x)
  \/ \E a, b \in Nodes : SyncDoc(a, b)
  \/ \E n, m \in Nodes, d \in Docs : Fetch(n, m, d)
  \/ \E n \in Nodes : Drain(n) \/ StaleDrop(n) \/ Refresh(n)
  \/ \E n \in Nodes, v \in written : Deliver(n, v)

\* The whole behaviour.
Spec == Init /\ [][Next]_vars

\* Every step but a source write is taken once it stays possible: a drain
\* owed, a version to deliver, a document to sync or fetch, a stale drop.
\* Source writes are bounded by MaxWrites, so they stop. A refresh with
\* nothing owed is the user's choice, so nothing forces it.
Fairness ==
  /\ \A n \in Nodes : WF_vars(Drain(n)) /\ WF_vars(StaleDrop(n))
  /\ \A n \in Nodes : WF_vars(\E v \in written : Deliver(n, v))
  /\ \A a, b \in Nodes : WF_vars(SyncDoc(a, b))
  /\ \A n, m \in Nodes, d \in Docs : WF_vars(Fetch(n, m, d))
\* The behaviour with that fairness, for the liveness property.
LiveSpec == Spec /\ Fairness

\* ---- Settled ----
\* Writes have stopped mattering: everything written is delivered, every
\* document link has carried its writes, no drain is owed, and no fetch or
\* stale drop is left to do. Nothing more happens without a new source write.
Settled ==
  /\ \A n \in Nodes : \A v \in written : v \in held[n] \/ Hole(n, v)
  /\ \A n \in Nodes : ~owed[n]
  /\ \A a, b \in Nodes : Link(a, b) \in SourceLinks => heldW[a] \subseteq heldW[b]
  /\ ~\E n, m \in Nodes, d \in Docs :
        /\ n \in ReExecuteNodes /\ Link(n, m) \in FetchLinks
        /\ Judged(heads[n]) /\ d \in DiffDocs(heads[n])
        /\ ~(DocW(heldW[m], d) \subseteq heldW[n])
  /\ ~\E n \in Nodes : \E s \in heads[n] : StaleDropOk(n, s)

\* ---- Invariants ----
\* No node's current version is one another node can never get. While one is,
\* the two cannot agree, until a later version both can get replaces it.
HeadsGettable == \A n, m \in Nodes : \A h \in heads[m] : ~Hole(n, h)

\* Once settled, every node serves the same head, so the same output.
Convergence == (Settled /\ HeadsGettable) => \A n, m \in Nodes : Served(n) = Served(m)

\* Once settled, if some maintainer holds every source write, every node
\* serves the view over the merged sources.
MergedOutput == (Settled /\ HeadsGettable /\ \E n \in Maintainers : heldW[n] = AllW) =>
                  \A n \in Nodes : Served(n).root = MergedRoot

\* A version never lists a head whose leaves its writer held no version for,
\* except leaves equal to the version's own (which its writer just computed).
MergeRanEveryHead == \A p \in ran : \A h \in p[1].par : \A d \in Docs :
  h.root[d] # p[1].root[d] => LeafHeld(p[2], d, h.root[d])

\* Equivalent heads (equal member roots) never count as split.
EquivalentNotSplit == \A n \in Nodes : Judged(heads[n]) = TrulySplit(heads[n])

\* A head covered (by the rule #3647 now has) is never kept beside the head
\* covering it: kept, it would count as split and send a ReExecute node to
\* re-execute for nothing. (Under that rule a covered head never wins the
\* head choice, so it is never served either.) A node missing history checks
\* with the headers it has when a version arrives, so it can keep one longer.
CoveredNeverKept == \A n \in Nodes \ ShortWalk :
  ~\E h, o \in heads[n] : CovBy(n, h, o, "Branch")

\* Version v was written only by nodes that can walk every header (none of
\* ShortWalk). The group's first version counts: no node wrote it.
FullWritten(v) == \A p \in ran : p[1] = v => p[3] \notin ShortWalk

\* A node never serves a late drain written by a node holding the whole
\* history: a version whose members an earlier version in another head's
\* history already has, written on that version or below it. A node missing
\* headers (ShortWalk) can still write one, as its walk cannot find the
\* earlier version, and a node with the whole history then serves it when its
\* CID is the greater (view-sync.md's head choice, Lean late_drain_winner_kept);
\* nor is a node missing headers checked here, as it cannot see the earlier version.
LateNeverServed == \A n \in Nodes \ ShortWalk : FullWritten(Served(n)) => ~\E o \in heads[n] :
  /\ o # Served(n) /\ Served(n).root # o.root
  /\ \E a \in AncAt(n, o) : /\ a.root = Served(n).root
                            /\ Served(n).par \subseteq ({a} \cup AncAt(n, a))

\* The covered-head rule never removes the head a node serves: on every step
\* that admits or writes a version v, the head that wins the head choice
\* among the heads with v added, before the covered-head rule runs, is still
\* a head once the rule has run (Lean guarded_served_same). This checks
\* Normalize itself, whatever covering rule it runs.
ServedStays == [][\A n \in Nodes : heads'[n] # heads[n] =>
  \* The version just admitted is newly held; the version just written is
  \* the node's new base.
  \A v \in (held'[n] \ held[n]) \cup {base'[n]} :
    LET A == Adopted(n, heads[n], v)
    IN heads'[n] = Normalize(n, A) => Winner(A, "Binary") \in heads'[n]]_vars

\* Admission owes a drain only when the drain could write something: some
\* head's history, the head included, lacks the node's own root. A step that
\* leaves the node's source writes as they are and newly owes it a drain is
\* an admission.
AdmissionOwesOnlyUnknown == [][\A n \in Nodes :
  (heldW'[n] = heldW[n] /\ ~owed[n] /\ owed'[n]) =>
    \E h \in heads'[n] : ~\E a \in {h} \cup AncAt(n, h) : a.root = Cur(n)]_vars

\* An All-scope view's admission owes nothing (#3647 option a): with its
\* source writes unchanged, no node newly owes a refresh.
AllScopeAdmissionOwesNothing == [][Scope = "All" => \A n \in Nodes :
  (heldW'[n] = heldW[n] /\ ~owed[n]) => ~owed'[n]]_vars

\* Even where the history between two heads cannot be walked, a node never
\* serves a version that another of its heads descends from.
AncestorNeverServed == \A n \in Nodes :
  ~\E h \in heads[n] : Served(n) \in Anc(h)

\* Once settled, an output other than the merged one is visible as a split.
SplitVisible == (Settled /\ HeadsGettable) =>
  \/ \A n \in Nodes : Served(n).root = MergedRoot
  \/ \E n \in Nodes : TrulySplit(heads[n])

\* A sanity check, not a guarantee: violated exactly when a node whose walk
\* ends early keeps a version beside its own descendant, which shows the
\* ShortWalk runs reach the case they are for.
NoLaggingHead == \A n \in Nodes : \A h, o \in heads[n] : h \notin Anc(o)

\* The rule always picks exactly one head (as every node compares bytes).
HeadChoiceDeterministic == \A n \in Nodes :
  Cardinality(Best(heads[n], "Binary")) = 1

\* The stand-in CIDs never collide (SHA-256 is assumed collision free).
NoCidCollision == \A a, b \in written : a # b => Hash(a) # Hash(b)

\* A sanity check, not a guarantee: violated exactly when the model reaches a
\* settled state after every source write, which shows the settled invariants
\* above are not vacuous (MC_ViewConvergence_Red_SettledReachable.cfg).
NeverSettles == ~(Settled /\ nextId > MaxWrites)

\* The priority bound never cuts a drain short: every owed drain can run.
\* Without this, a path that would write a version past MaxPrio stops with a
\* drain owed, never settles, and the settled invariants check nothing there.
PrioBoundUnreached == \A n \in Maintainers : owed[n] => ENABLED Drain(n)

\* Once source writes stop, every node eventually settles and stays settled:
\* nodes stop writing versions to each other.
PROP_Settles == <>[]Settled
====
