---------------- MODULE DeferredVectorPendingLimit ----------------
\* The story: a deferred vector index may hold pending writes until a drain
\* applies them. Its pendingLimit chooses one of three ways a write lands:
\* unlimited defers every write, zero updates the graph inline, and a positive
\* bound defers new documents until the pending set is full, then rejects them.
\* A document that already has a pending entry can always replace it.
\*
\* Who acts: writers for documents, and the drain that applies pending writes.
\* What must never happen: a bounded pending set grows past its bound, an
\* inline index leaves a pending write, an unlimited index rejects, or a search
\* misses a document's latest committed vector.
\*
\* Code it models:
\*   crates/database/db/src/index/vector/index/deferred.rs pending_write
\*   crates/database/db/src/index/vector/index.rs save, delete
\*   crates/database/db/src/index/vector/pending/search.rs merge_pending
\*   crates/database/db/src/index/vector/pending/drain.rs drain_vector_turn
EXTENDS Naturals, FiniteSets

CONSTANTS
  Nodes,           \* the documents whose vectors the index holds
  MaxWrites,       \* the number of write attempts explored
  Policy,          \* "Unlimited", "Inline", or "Bounded"
  Bound,           \* the positive limit when Policy is "Bounded"
  EnforceBound,    \* "On": bounded writes check the limit | "Off": planted bug
  ZeroDefers,      \* FALSE: zero inlines | TRUE: planted zero-limit bug
  UnlimitedRejects \* FALSE: no limit never rejects | TRUE: planted no-limit bug

\* The policy is one of the three supported behaviors.
ASSUME Policy \in {"Unlimited", "Inline", "Bounded"}
\* A positive bound is a natural number; green runs use a nonzero one.
ASSUME Bound \in Nat
\* The guard switch is one of its two values.
ASSUME EnforceBound \in {"On", "Off"}
\* The planted zero-limit behavior is a flag.
ASSUME ZeroDefers \in BOOLEAN
\* The planted unlimited-reject behavior is a flag.
ASSUME UnlimitedRejects \in BOOLEAN
\* At least one write can be attempted.
ASSUME MaxWrites \in Nat

\* No pending entry uses zero as its write id.
NoEntry == 0
\* The write ids explored, plus zero for no vector.
WriteIds == 0..MaxWrites
\* The outcomes a write or drain can record.
Outcomes == {"idle", "inline", "defer", "reject", "drain"}

VARIABLES
  doc,        \* each document's latest write id, or zero for no vector
  graph,      \* each document's graph write id, or zero for no graph node
  pending,    \* each document's pending write id, or zero for no entry
  attempts,   \* how many writes have been attempted
  lastOutcome \* the latest write or drain outcome

\* All variables, for stuttering and fairness.
vars == <<doc, graph, pending, attempts, lastOutcome>>

\* The documents with a pending entry.
PendingNodes == {n \in Nodes : pending[n] /= NoEntry}

\* What a search sees for one document: the pending entry when there is one, else the graph.
Seen(n) ==
  IF pending[n] /= NoEntry
  THEN {<<n, pending[n]>>}
  ELSE IF graph[n] /= NoEntry THEN {<<n, graph[n]>>} ELSE {}

\* What a search returns over every document.
Search == UNION {Seen(n) : n \in Nodes}

\* What a search should return: every document's latest committed vector.
LatestSeen(n) == IF doc[n] /= NoEntry THEN {<<n, doc[n]>>} ELSE {}

\* The union of every document's latest hit.
Latest == UNION {LatestSeen(n) : n \in Nodes}

\* Every variable stays in its range.
TypeOK ==
  /\ doc \in [Nodes -> WriteIds]
  /\ graph \in [Nodes -> WriteIds]
  /\ pending \in [Nodes -> WriteIds]
  /\ attempts \in 0..MaxWrites
  /\ lastOutcome \in Outcomes

\* Start with no documents indexed, no pending writes, and no attempts.
Init ==
  /\ doc = [n \in Nodes |-> NoEntry]
  /\ graph = [n \in Nodes |-> NoEntry]
  /\ pending = [n \in Nodes |-> NoEntry]
  /\ attempts = 0
  /\ lastOutcome = "idle"

\* One write attempt for document n.
Write(n) ==
  /\ attempts < MaxWrites
  /\ LET w == attempts + 1
         existing == pending[n] /= NoEntry
         count == Cardinality(PendingNodes)
     IN \/ \* Inline mode writes the graph in the writing transaction.
           /\ Policy = "Inline"
           /\ ~ZeroDefers
           /\ doc' = [doc EXCEPT ![n] = w]
           /\ graph' = [graph EXCEPT ![n] = w]
           /\ pending' = [pending EXCEPT ![n] = NoEntry]
           /\ lastOutcome' = "inline"
        \/ \* Deferred modes record a pending entry.
           /\ Policy /= "Inline" \/ ZeroDefers
           /\ Policy /= "Bounded" \/ existing \/ EnforceBound = "Off" \/ count < Bound
           /\ doc' = [doc EXCEPT ![n] = w]
           /\ pending' = [pending EXCEPT ![n] = w]
           /\ UNCHANGED graph
           /\ lastOutcome' = "defer"
        \/ \* A bounded full set rejects a new document; the red flag rejects without a limit.
           /\ \/ Policy = "Bounded" /\ ~existing /\ EnforceBound = "On" /\ count >= Bound
              \/ Policy = "Unlimited" /\ UnlimitedRejects
           /\ UNCHANGED <<doc, graph, pending>>
           /\ lastOutcome' = "reject"
  /\ attempts' = attempts + 1

\* A drain applies one pending write to the graph and removes it.
Drain(n) ==
  /\ pending[n] /= NoEntry
  /\ graph' = [graph EXCEPT ![n] = pending[n]]
  /\ pending' = [pending EXCEPT ![n] = NoEntry]
  /\ lastOutcome' = "drain"
  /\ UNCHANGED <<doc, attempts>>

\* A write or drain happens next.
Next ==
  \/ \E n \in Nodes : Write(n) \/ Drain(n)

\* Start in Init and take any finite or infinite sequence of the actions.
Spec == Init /\ [][Next]_vars

\* Promise: every value stays in its range.
INV_TypeOK == TypeOK

\* Promise: a search returns exactly every document's latest committed vector.
INV_SearchSeesLatest == Search = Latest

\* Promise: a bounded pending set never grows past its positive limit.
INV_PendingBounded == Policy /= "Bounded" \/ Cardinality(PendingNodes) <= Bound

\* Promise: zero-limit mode leaves nothing pending.
INV_InlineNoPending == Policy /= "Inline" \/ PendingNodes = {}

\* Promise: only the positive bounded mode rejects a write.
INV_RejectOnlyBounded == lastOutcome /= "reject" \/ Policy = "Bounded"

==================================================================
