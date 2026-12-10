---- MODULE ViewLeafSet ----
\* The story. A member's leaf is a hash of the head CIDs of the fields the
\* view reads. Before a maintainer M lists a competing head h as a parent of
\* a new group version, it must show it holds, applied, every field block
\* h's leaf names for a member whose leaf differs (the merge precondition).
\* A hash does not say which blocks those are, so M asks peers for the CID
\* set behind the leaf, checks that the set hashes to the leaf, and then
\* checks that each block in it is applied on M, not merely stored.
\*
\* Who acts:
\*   - M, which stores field blocks as they arrive, applies them later (the
\*     merge commits and claims the block's applied key, h/p/), asks a peer
\*     for the set, and checks a reply;
\*   - honest peers, which answer with the true set while they keep it; a
\*     peer keeps the set of every leaf reachable from a member tree it
\*     keeps, and its own state can move on at any time;
\*   - one forging peer, which answers with any set it likes.
\*
\* What must never happen: M lists h without having applied every block h's
\* leaf names (a forged set, or a block stored but not yet applied, would let
\* it claim writes it never merged). And if M comes to hold every block
\* applied, it eventually lists h, even after every honest peer's own state
\* has moved on.
\*
\* Abstractions. One head h, one member whose leaf differs, one maintainer M.
\* A set of block names stands for a CID set; SHA-256 is assumed collision
\* free, so a set hashes to h's leaf exactly when it is h's true set.
\*
\* Code it models (all planned, named by module path as no file exists yet):
\*   planned: db::view::group::heads::mergeable_parents (the precondition under head-hash leaves)
\*   planned: db::view::group::leaf_sets (the local store of leaf hash -> CID set, reclaimed with member trees)
\*   planned: p2p::message::view_leaf_set (ViewLeafSetRequest / ViewLeafSetReply)
\*   crates/database/db/src/merge/merge_handler/field_ops.rs (the applied key h/p/ a merge claims)
EXTENDS Naturals, FiniteSets

CONSTANTS
  Blocks,      \* the field blocks that exist
  TrueSet,     \* the blocks h's leaf names (its true CID set)
  Honest,      \* the honest peers
  Forger,      \* the forging peer, or "none"
  HashCheck,   \* "On": M checks a reply hashes to the leaf | "Off" (bug): it trusts any reply
  AppliedCheck,\* "Applied": a block must be applied on M | "Stored" (bug): stored is enough
  Retention    \* "Reachable": a peer keeps a set while a kept tree reaches its leaf | "Current" (bug): only while it is the peer's own state

\* h's true set is made of existing blocks, and is not empty.
ASSUME TrueSet \subseteq Blocks /\ TrueSet # {}
\* Each switch is one of the values its comment lists.
ASSUME HashCheck \in {"On", "Off"} /\ AppliedCheck \in {"Applied", "Stored"}
\* Same for retention.
ASSUME Retention \in {"Reachable", "Current"}

VARIABLES
  stored,   \* the blocks M has stored
  applied,  \* the blocks M has applied (a merge committed them)
  keeps,    \* the honest peers that still keep h's set
  reply,    \* a peer's answer waiting for M's check: on, and the set it names
  listed    \* whether M has listed h as a parent

vars == <<stored, applied, keeps, reply, listed>>

\* "No reply waiting" (a record, so TLC can compare it with one that is).
NoReply == [on |-> FALSE, set |-> {}]
\* Every peer M can ask.
Peers == Honest \cup (IF Forger = "none" THEN {} ELSE {Forger})

TypeOK ==
  \* M's stored and applied blocks are blocks, and applied ones are stored.
  /\ stored \subseteq Blocks /\ applied \subseteq stored
  \* The peers keeping the set are honest peers.
  /\ keeps \subseteq Honest
  \* A reply is a flag and a set of blocks.
  /\ reply \in [on : BOOLEAN, set : SUBSET Blocks]
  \* Listed is a yes or no.
  /\ listed \in BOOLEAN

Init ==
  \* M holds none of h's blocks yet.
  /\ stored = {} /\ applied = {}
  \* Every honest peer keeps the set: h is current where it was written.
  /\ keeps = Honest
  \* Nothing is asked or listed yet.
  /\ reply = NoReply /\ listed = FALSE

\* A field block arrives and is stored, not yet applied.
Store(b) ==
  /\ b \notin stored
  /\ stored' = stored \cup {b}
  /\ UNCHANGED <<applied, keeps, reply, listed>>

\* The merge of a stored block commits: it is applied.
Apply(b) ==
  /\ b \in stored \ applied
  /\ applied' = applied \cup {b}
  /\ UNCHANGED <<stored, keeps, reply, listed>>

\* An honest peer's own state moves on. Under "Reachable" it still keeps h's
\* set, since h is still a head where M is; under the bug it drops it.
MoveOn(p) ==
  /\ p \in keeps
  /\ Retention = "Current"
  /\ keeps' = keeps \ {p}
  /\ UNCHANGED <<stored, applied, reply, listed>>

\* M asks peer p for h's set. An honest peer that keeps it answers the true
\* set; one that does not answers nothing; the forger answers any set.
Ask(p) ==
  /\ ~listed
  /\ reply = NoReply
  /\ p \in Peers
  /\ IF p = Forger
       THEN \E s \in SUBSET Blocks : reply' = [on |-> TRUE, set |-> s]
       ELSE /\ p \in keeps
            /\ reply' = [on |-> TRUE, set |-> TrueSet]
  /\ UNCHANGED <<stored, applied, keeps, listed>>

\* M checks a reply: it must hash to h's leaf (be the true set, as SHA-256 is
\* collision free), and every block in it must be applied (or, under the bug,
\* stored). It lists h only if both hold; either way the reply is used up.
Check ==
  /\ reply.on
  /\ LET hashOk == HashCheck = "On" => reply.set = TrueSet
         have == IF AppliedCheck = "Applied" THEN applied ELSE stored
     IN listed' = (hashOk /\ reply.set \subseteq have)
  /\ reply' = NoReply
  /\ UNCHANGED <<stored, applied, keeps>>

Next ==
  \/ \E b \in Blocks : Store(b) \/ Apply(b)
  \/ \E p \in Honest : MoveOn(p)
  \/ \E p \in Peers : Ask(p)
  \/ Check

\* M keeps storing and applying h's blocks and checks replies; the forger and
\* peers moving on are not forced. M asks its peers in turn, so a forger that
\* answers often cannot crowd out an honest peer: asking each honest peer is
\* strongly fair (taken if possible again and again, not only continuously).
Fairness ==
  /\ \A b \in TrueSet : WF_vars(Store(b)) /\ WF_vars(Apply(b))
  /\ \A p \in Honest : SF_vars(Ask(p))
  /\ WF_vars(Check)

Spec == Init /\ [][Next]_vars /\ Fairness

\* M never lists h without having applied every block h's leaf names.
INV_ListedOnlyIfApplied == listed => TrueSet \subseteq applied

\* Once M has applied every block h's leaf names, it eventually lists h.
PROP_ListsOnceApplied == (TrueSet \subseteq applied) ~> listed
====
