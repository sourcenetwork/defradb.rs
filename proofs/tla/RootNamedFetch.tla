---------------------------- MODULE RootNamedFetch ----------------------------
\* The story. A document's history is a DAG of six updates. Its spine is
\* composite blocks C1..C6, each linking the one before it. Every update sets
\* the field f, so each composite carries a block of f, and each f block
\* links the f block before it. Every second update also sets the field g, so
\* C2, C4 and C6 carry a block of g, and each g block links the g block two
\* updates back. A provider holds the whole DAG; gossip has already handed
\* the receiver the new head C6.
\*
\* The receiver asks the provider for what it misses, over a rooted
\* transport (pinc). The provider answers one of two ways:
\*   - when the receiver names merged composites it holds (its haves) and
\*     every block asked for is a composite, it walks the spine and sends
\*     exactly the blocks below the asked ones outside the haves' closures;
\*   - otherwise it sends every block within a depth cut below the asked
\*     ones, because it cannot see what the receiver holds.
\*
\* The fix: a document's fetch names the root and asks with no cut, once,
\* when the provider can leave out all the receiver holds: the receiver names
\* a have, names the blocks it holds without their history as present (the
\* provider walks through those and never sends them), or holds nothing below
\* the root. A branchable collection's blocks (which name no haves) keep
\* asking for the missing frontier with a cut that doubles.
\*
\* Four receivers:
\*   "steady": holds the history C1..C5 and names C5 as its have;
\*   "empty":  holds only C6, so names no have;
\*   "partial": was pushed C6's update and C5 but merged none of it, so
\*             holds blocks below C6, names no have, and names all it holds
\*             present;
\*   "branch": the same DAG standing for a branchable collection's blocks:
\*             holds C1..C5, names no have.
\*
\* What must never happen:
\*   - a document's receiver is sent a block it already holds, other than
\*     the root it asked for by name;
\*   - a fetch that may name its root needs more than one request;
\*   - a provider that sheds the first root-named request leaves the next
\*     provider asking for a frontier instead of naming the root;
\*   - a branchable fetch is sent more of its held history than one cut;
\*   - an honest fetch stops before the whole DAG is held.
\*
\* Rust: crates/database/p2p/src/sync/coordinator/dag_fetcher.rs held_below_root
\* (the present blocks); crates/database/p2p/src/sync/coordinator/rooted_request.rs
\* rooted_request
\* (a document whose root is a composite, or not yet held, names the root
\* with ClosureDepth::whole; an empty doc_id, a branchable collection, keeps
\* the missing CIDs and the current cut); crates/database/p2p/src/sync/coordinator/
\* dag_fetcher.rs poll_fetch_blocks and poll_fetch_rooted_provider (each
\* request a rooted transport sends asks for what rooted_request names;
\* poll_fetch_rooted_provider and poll_fetch_blocks only set
\* rooted_frontier_only after a root-named reply lands; a shed first provider
\* leaves the flag clear for the next provider. The model's rooted variable
\* is that flag and its Shed step is a provider answering Busy before any
\* reply lands);
\* crates/database/p2p/src/sync/coordinator/closure_depth.rs ClosureDepth::whole,
\* initial and widen; crates/database/p2p/src/sync/car/region.rs collect_missing_region
\* (the spine walk, and its depth-cut fallback for a want that is not a
\* composite or with no have held); crates/database/p2p/src/sync/coordinator/
\* event_handler/car.rs drop_held_blocks (counts car_received_already_held
\* without the fetch's root).
EXTENDS Naturals, FiniteSets
\* Correspondence: this is ordinary available history, even with a verifier.
\* Certified-head recovery is exact, not rooted. A completed rooted response
\* with a compacted gap is CheckpointProbe.tla, outside INV_OneRequest here.

\* Bug: "none" keeps every guard (GREEN); each other value removes one:
\*   "frontier" a document asks for its missing frontier at a depth cut, as
\*              before the fix                        -> INV_HeldNotResent
\*   "window"   a document with no haves asks with a doubling cut instead of
\*              once with none                        -> INV_HeldNotResent
\*   "whole"    a branchable fetch asks with no cut too -> INV_BranchCut
\*   "nohaves"  the provider ignores the haves, so even a root-named request
\*              gets its shared history sent back  -> INV_HeldNotResent
\*   "nopresent" a document holding blocks below its root, with no have,
\*              names its root but no present block   -> INV_HeldNotResent
\*   "predispatch" a fetch marks rooted_frontier_only when it sends a
\*              root-named request, before any reply lands, so a shed first
\*              provider leaves the retry naming a frontier -> INV_ShedKeepsRootNamed
CONSTANTS Bug

\* The composites, the spine.
Spine == {"C1", "C2", "C3", "C4", "C5", "C6"}

\* The blocks of field f, one per update.
F == {"f1", "f2", "f3", "f4", "f5", "f6"}

\* The blocks of field g, one every second update.
G == {"g2", "g4", "g6"}

\* Every block of the DAG.
Blocks == Spine \cup F \cup G

\* The new head the receiver was told of.
Root == "C6"

\* Each block's links: a composite links the composite before it and carries
\* its update's field blocks; a field block links that field's block before it.
Links(b) ==
  CASE b = "C2" -> {"C1", "f2", "g2"}
    [] b = "C3" -> {"C2", "f3"}
    [] b = "C4" -> {"C3", "f4", "g4"}
    [] b = "C5" -> {"C4", "f5"}
    [] b = "C6" -> {"C5", "f6", "g6"}
    [] b = "C1" -> {"f1"}
    [] b = "f2" -> {"f1"}
    [] b = "f3" -> {"f2"}
    [] b = "f4" -> {"f3"}
    [] b = "f5" -> {"f4"}
    [] b = "f6" -> {"f5"}
    [] b = "g4" -> {"g2"}
    [] b = "g6" -> {"g4"}
    [] OTHER    -> {}

\* The blocks within `n` links below `S`, `S` included.
RECURSIVE Reach(_, _)
Reach(S, n) == IF n = 0 THEN S ELSE Reach(S \cup UNION {Links(b) : b \in S}, n - 1)

\* Everything below `S`: the DAG is eleven links deep at most.
Closure(S) == Reach(S, 12)

\* "No cut": deeper than the DAG, like ClosureDepth::whole.
Whole == 12

\* What each receiver holds at the start.
Start(w) ==
  CASE w = "steady" -> {"C1", "C2", "C3", "C4", "C5", "f1", "f2", "f3", "f4",
                        "f5", "g2", "g4", Root}
    [] w = "empty"  -> {Root}
    [] w = "partial" -> {Root, "C5", "f6", "g6", "f5"}
    [] OTHER        -> {"C1", "C2", "C3", "C4", "C5", "f1", "f2", "f3", "f4",
                        "f5", "g2", "g4"}

\* The haves each receiver names.
Haves(w) == IF w = "steady" THEN {"C5"} ELSE {}

\* Whether the receiver is fetching a document (not a branchable collection).
IsDoc(w) == w # "branch"

\* The blocks each receiver names present: the partial receiver holds its
\* blocks without their history ("nopresent" names none).
Present(w) == IF w = "partial" /\ Bug # "nopresent" THEN Start(w) ELSE {}

\* Whether a document's fetch may name its root: it names a have or a
\* present block, or holds nothing below the root ("nopresent" names the
\* root as if it still named its present blocks).
NamesRoot(w) ==
  IsDoc(w) /\ (Haves(w) # {} \/ Present(w) # {} \/ Links(Root) \cap Start(w) = {}
               \/ (Bug = "nopresent" /\ w = "partial"))

\* Whether the next request names the root whole: the fetch may name its
\* root, no root-named reply has switched it to the frontier, and the bug
\* does not force a first frontier request ("frontier", "window" without
\* haves).
RootNamedNow(w, flag) ==
  NamesRoot(w) /\ ~flag
  /\ ~(Bug = "frontier" \/ (Bug = "window" /\ Haves(w) = {}))

\* The missing blocks a held block links: what a frontier request names.
Frontier(r) ==
  IF Root \notin r THEN {Root}
  ELSE {b \in Closure({Root}) \ r : \E a \in Closure({Root}) \cap r : b \in Links(a)}

\* What the provider sends for `wants` at cut `cut`, given the haves and
\* the present blocks. With a held have and only composites asked, the
\* spine walk: what is asked, and every block below it outside the haves'
\* closures. Otherwise the depth cut, which also walks through present
\* blocks. Present blocks are never sent. The "nohaves" bug reads the
\* haves as none, as the sibling ExactDagFetch's does.
Serve(wants, cut, haves, present) ==
  (IF Bug # "nohaves" /\ haves # {} /\ wants \subseteq Spine
   THEN wants \cup (Closure(wants) \ Closure(haves))
   ELSE Reach(wants, cut)) \ present

\* rhas: what the receiver holds. round: the request it is on. cut: the cut
\* of the next frontier request. sentHeld: held blocks sent back, the root
\* asked for by name left out. phase: "ask" or "done". world: the receiver.
\* rooted: rooted_frontier_only, set only once a root-named reply lands.
\* shed: a root-named request was shed as busy before any reply landed.
VARIABLES rhas, round, cut, sentHeld, phase, world, rooted, shed

\* Every variable, for UNCHANGED.
vars == <<rhas, round, cut, sentHeld, phase, world, rooted, shed>>

\* The first request: a document names the root with no cut ("frontier" asks
\* for the frontier at the first cut, "window" does so without haves); a
\* branchable fetch asks for its frontier at the first cut ("whole" with none).
FirstWants(w, flag) ==
  IF RootNamedNow(w, flag)
  THEN {Root}
  ELSE Frontier(Start(w))
FirstCut(w, flag) ==
  IF RootNamedNow(w, flag) \/ (~IsDoc(w) /\ Bug = "whole")
  THEN Whole
  ELSE 2

\* Each receiver starts on its first request.
Init ==
  /\ world \in {"steady", "empty", "partial", "branch"}
  /\ rhas = Start(world)
  /\ round = 0
  /\ cut = 2
  /\ sentHeld = 0
  /\ phase = "ask"
  /\ rooted = FALSE
  /\ shed = FALSE

\* One request and its response: the first as above, each later one names
\* the missing frontier at the current cut, which then doubles.
Ask ==
  \* Only while the fetch still asks.
  /\ phase = "ask"
  \* What this request names: the first request's choice, later the frontier.
  /\ LET wants == IF round = 0 THEN FirstWants(world, rooted) ELSE Frontier(rhas)
         \* The cut it carries: the first request's, later the doubling one.
         c     == IF round = 0 THEN FirstCut(world, rooted) ELSE cut
         \* What the provider sends back.
         got   == Serve(wants, c, Haves(world), IF round = 0 THEN Present(world) ELSE {})
         \* What the receiver holds once the response is stored.
         r     == rhas \cup got
         \* Held blocks sent back are counted, the root named by name left out.
     IN /\ sentHeld' = sentHeld + Cardinality((got \cap rhas) \ {Root})
        \* The receiver stores what arrived.
        /\ rhas' = r
        \* One more request is spent.
        /\ round' = round + 1
        \* A later request doubles the cut for the next one.
        /\ cut' = IF round = 0 THEN cut ELSE cut * 2
        \* A root-named reply keeps the flag as it is here; only Shed models a
        \* provider that answers before a reply lands.
        /\ rooted' = (rooted \/ (round = 0 /\ RootNamedNow(world, rooted)))
        \* The fetch ends once the DAG is held, or gives up after five rounds.
        /\ phase' = IF Closure({Root}) \subseteq r \/ round >= 5 THEN "done" ELSE "ask"
  \* The receiver stays the same one, and no shed attempt is spent by a reply.
  /\ UNCHANGED <<world, shed>>

\* A provider sheds a root-named request as busy before any reply lands: no
\* blocks arrive and the request is tried again. The guard leaves the flag
\* clear so the retry still names the root; the "predispatch" bug sets it
\* before the outcome is known.
Shed ==
  \* Only while the fetch still asks.
  /\ phase = "ask"
  \* Only the first request can be shed (the rooted test path sends once).
  /\ round = 0
  \* A provider sheds at most one request per fetch here.
  /\ ~shed
  \* The request that is shed named the root whole.
  /\ RootNamedNow(world, rooted)
  \* The flag stays clear unless the predispatch bug sets it before the reply.
  /\ rooted' = IF Bug = "predispatch" THEN TRUE ELSE rooted
  \* This fetch has used its shed attempt.
  /\ shed' = TRUE
  \* Nothing arrived and no request round or cut changed.
  /\ UNCHANGED <<rhas, round, cut, sentHeld, phase, world>>

\* The fetch is over; it stays over.
Done ==
  /\ phase = "done"
  /\ UNCHANGED vars

\* One step of the fetch: ask, a provider may shed the root-named request, or
\* the fetch is over.
Next == Ask \/ Shed \/ Done

\* The fetch, from any receiver.
Spec == Init /\ [][Next]_vars

\* Every variable stays in its range.
INV_TypeOK ==
  /\ rhas \subseteq Blocks
  /\ round \in 0..6
  /\ phase \in {"ask", "done"}
  /\ rooted \in BOOLEAN
  /\ shed \in BOOLEAN

\* A document's receiver is never sent a block it holds, but the named root.
INV_HeldNotResent == IsDoc(world) => sentHeld = 0

\* A fetch that may name its root is one request.
INV_OneRequest == NamesRoot(world) => round <= 1

\* A shed root-named request leaves the flag clear until a reply lands, so the
\* retry still names the root.
INV_ShedKeepsRootNamed == (shed /\ round = 0) => RootNamedNow(world, rooted)

\* A branchable fetch gets back at most what its first cut reaches of its
\* held history: the four held blocks within two links of the new head.
INV_BranchCut == ~IsDoc(world) => sentHeld <= 4

\* A finished fetch holds the whole DAG.
INV_Converges == phase = "done" => Closure({Root}) \subseteq rhas
=============================================================================
