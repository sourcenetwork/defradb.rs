----------------------------- MODULE ReceiveGate -----------------------------
\* The story. Peers push document heads to a node. The node may have a
\* replication filter, and it checks each pushed document against it twice
\* before the merge: first on what it already
\* has when the push arrives (the head block, any CAR sent with it, its own
\* store), before it stores the head or fetches anything; and again on the
\* CAR it fetches, before it imports that CAR's blocks. The merge checks once
\* more, as a backstop, for documents neither check could judge (no CAR came
\* and nobody served one, so the blocks came from the slow DAG walk).
\*
\* Each document either should be refused or kept ("truth"), and whether the
\* deciding value is at hand when it arrives, or only in its CAR, is chosen
\* by the world.
\*
\* The node may also be in Vera mode, where it takes only signed documents
\* into a collection under a policy. Whether a pushed document is such an
\* unsigned one is written on its head, so the node sees it the moment the
\* push arrives, before the filter is asked. That refusal is not silent: the
\* sender is answered with it and the node counts it.
\*
\* What must never happen:
\*   - a document refused on arrival leaves any block behind;
\*   - a document refused after its CAR is fetched has that CAR's blocks
\*     imported;
\*   - a document that should be refused is merged;
\*   - a document that should be kept is refused;
\*   - an unsigned document of a policy collection is stored or fetched, or
\*     is refused without its sender being answered and the refusal counted;
\*   - the node counts a refusal in its sync status before that refusal is
\*     settled, so a client that waits on the count would check too early.
\*
\* Rust: crates/database/p2p/src/sync/coordinator/receive_gate.rs
\* SyncCoordinator::arrival_refusal (the unsigned refusal, called from the
\* gossip and pushlog handlers before gate_arrival; it counts the refusal,
\* and event_handler/pushlog.rs build_pushlog_reply answers the sender),
\* SyncCoordinator::gate_arrival (the first check, called from the gossip
\* and pushlog handlers before the manager stores the head) and
\* SyncCoordinator::gate_fetched (the second check, called from
\* event_handler/car.rs before a fetched CAR is imported); both end a refusal
\* with SyncDiagnostics::record_receive_gate_refusal, the
\* `receive_gate_refusals` count in the sync status (the Count step; the
\* unsigned refusal has its own count, `unsigned_documents_refused`);
\* crates/database/db/src/receive_gate.rs DbReceiveGate::refusal (the unsigned
\* refusal) and DbReceiveGate::allows (both checks);
\* crates/database/db/src/merge/unsigned.rs refuses_unsigned (what makes a
\* document an unsigned one of a policy collection); the merge's own filter
\* check in
\* crates/database/db/src/merge/merge_handler/composite_fields.rs (the backstop).
EXTENDS Naturals, FiniteSets

\* Each Bug value removes exactly one guard, so its RED config must fail on
\* the invariant named next to it. "none" keeps every guard (GREEN).
\*   "storefirst" store the head before the first check -> INV_ArrivalRefusalStoresNothing
\*   "noafter"    import a fetched CAR unchecked         -> INV_FetchRefusalImportsNothing
\*   "nobackstop" merge without the merge-time check     -> INV_RefusedNeverMerged
\*   "eager"      refuse when the value is not at hand    -> INV_KeptIsKept
\*   "unsignedthrough" let an unsigned head through at arrival -> INV_UnsignedStoresNothing
\*   "countchecks" count every checked document, kept or not -> INV_CountedIsSettled
\*   "countundischarged" count a fetch refusal whose root was not discharged -> INV_CountedIsSettled
CONSTANT Bug

\* Two documents are enough: each can be refused or kept, with its deciding
\* value at hand on arrival or not, and its CAR served or not.
Docs == {"a", "b"}

\* truth: per document, what a check that sees its deciding value says.
\* unsigned: per document, whether it is an unsigned document of a
\*   collection under a policy pushed to a node in Vera mode (what
\*   refuses_unsigned answers on its head).
\* atHand: per document, whether that value is at hand on arrival (the head,
\*   a CAR sent with it, or the local store hold it).
\* served: per document, whether a peer serves its CAR when asked.
\* phase: per document, where it is: "pushed" (not arrived yet), "pending"
\*   (head stored, CAR to fetch), "ready" (every block here, merge next),
\*   "merged", or "refused".
\* head, rest: per document, whether its head block, and the rest of its
\*   blocks, are stored.
\* refusedAt: per document, which check refused it: "none", "unsigned",
\*   "arrival", "fetch" or "merge".
\* answered: per document, whether its sender was answered with the
\*   unsigned refusal.
\* unsignedCounted: how many unsigned refusals the node has counted.
\* counted: per document, whether the sync status has counted its filter
\*   refusal (`receive_gate_refusals`).
\* discharged: per document, whether a fetch refusal discharged its root
\*   (marking it merged can fail on a store error; the root then stays
\*   pending).
VARIABLES truth, unsigned, atHand, served, phase, head, rest, refusedAt,
          answered, unsignedCounted, counted, discharged

\* Every variable, for UNCHANGED.
vars == <<truth, unsigned, atHand, served, phase, head, rest, refusedAt,
          answered, unsignedCounted, counted, discharged>>

\* The world picks each document's truth, what is at hand and who serves.
Init ==
  /\ truth \in [Docs -> {"keep", "refuse"}]
  /\ unsigned \in [Docs -> BOOLEAN]
  /\ atHand \in [Docs -> BOOLEAN]
  /\ served \in [Docs -> BOOLEAN]
  /\ phase = [d \in Docs |-> "pushed"]
  /\ head = [d \in Docs |-> FALSE]
  /\ rest = [d \in Docs |-> FALSE]
  /\ refusedAt = [d \in Docs |-> "none"]
  /\ answered = [d \in Docs |-> FALSE]
  /\ unsignedCounted = 0
  /\ counted = [d \in Docs |-> FALSE]
  /\ discharged = [d \in Docs |-> FALSE]

\* What a check says when it can see the deciding value: the truth. When it
\* cannot, it lets the document go on (the "eager" bug refuses it instead).
Says(d, sees) ==
  IF sees THEN truth[d]
  ELSE IF Bug = "eager" THEN "refuse" ELSE "keep"

\* Whether the node refuses d on arrival for being unsigned (the
\* "unsignedthrough" bug never does, and lets the head go on).
RefusesUnsigned(d) == unsigned[d] /\ Bug # "unsignedthrough"

\* Document d arrives. An unsigned document of a policy collection is
\* refused first: nothing is stored, its sender is answered and the refusal
\* is counted. Otherwise the first check runs before anything is stored (the
\* "storefirst" bug stores the head first). Refused, it is done; kept, its
\* head is stored and its CAR is to be fetched.
Arrive(d) ==
  /\ phase[d] = "pushed"
  /\ IF RefusesUnsigned(d)
     THEN /\ phase' = [phase EXCEPT ![d] = "refused"]
          /\ refusedAt' = [refusedAt EXCEPT ![d] = "unsigned"]
          /\ answered' = [answered EXCEPT ![d] = TRUE]
          /\ unsignedCounted' = unsignedCounted + 1
          /\ UNCHANGED head
     ELSE IF Says(d, atHand[d]) = "refuse"
     THEN /\ phase' = [phase EXCEPT ![d] = "refused"]
          /\ refusedAt' = [refusedAt EXCEPT ![d] = "arrival"]
          /\ head' = [head EXCEPT ![d] = (Bug = "storefirst")]
          /\ UNCHANGED <<answered, unsignedCounted>>
     ELSE /\ phase' = [phase EXCEPT ![d] = "pending"]
          /\ head' = [head EXCEPT ![d] = TRUE]
          /\ UNCHANGED <<refusedAt, answered, unsignedCounted>>
  /\ UNCHANGED <<truth, unsigned, atHand, served, rest, counted, discharged>>

\* Its CAR is fetched. The CAR holds the deciding value, so the second check
\* sees it; refused, nothing of the CAR is imported (the "noafter" bug skips
\* the check and imports it), and the node tries to discharge the root, which
\* the world lets succeed or fail. Kept, its blocks are imported.
FetchCar(d) ==
  /\ phase[d] = "pending" /\ served[d]
  /\ IF Bug # "noafter" /\ Says(d, TRUE) = "refuse"
     THEN /\ phase' = [phase EXCEPT ![d] = "refused"]
          /\ refusedAt' = [refusedAt EXCEPT ![d] = "fetch"]
          /\ \E ok \in BOOLEAN : discharged' = [discharged EXCEPT ![d] = ok]
          /\ UNCHANGED rest
     ELSE /\ phase' = [phase EXCEPT ![d] = "ready"]
          /\ rest' = [rest EXCEPT ![d] = TRUE]
          /\ UNCHANGED <<refusedAt, discharged>>
  /\ UNCHANGED <<truth, unsigned, atHand, served, head, answered,
                 unsignedCounted, counted>>

\* Nobody serves its CAR: the slow DAG walk brings its blocks, unchecked.
Walk(d) ==
  /\ phase[d] = "pending" /\ ~served[d]
  /\ phase' = [phase EXCEPT ![d] = "ready"]
  /\ rest' = [rest EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<truth, unsigned, atHand, served, head, refusedAt, answered,
                 unsignedCounted, counted, discharged>>

\* The merge checks the document as merged, seeing every value and whether
\* it is unsigned (the "nobackstop" bug merges it unchecked). A refusal
\* here answers nobody: the push was answered long ago.
Merge(d) ==
  /\ phase[d] = "ready"
  /\ IF Bug # "nobackstop" /\ (truth[d] = "refuse" \/ unsigned[d])
     THEN /\ phase' = [phase EXCEPT ![d] = "refused"]
          /\ refusedAt' = [refusedAt EXCEPT ![d] = "merge"]
     ELSE /\ phase' = [phase EXCEPT ![d] = "merged"]
          /\ UNCHANGED refusedAt
  /\ UNCHANGED <<truth, unsigned, atHand, served, head, rest, answered,
                 unsignedCounted, counted, discharged>>

\* The node adds one to `receive_gate_refusals` for document d, as the last
\* thing a filter check does once it refused d: an arrival refusal stored no
\* block; a fetch refusal imported none of its CAR (the head kept on arrival
\* stays) and counts only once its root is discharged. The merge's own
\* refusal and the unsigned refusal are not counted here. (The "countchecks"
\* bug counts every document a check has looked at, kept ones included; the
\* "countundischarged" bug counts a fetch refusal whose root is still
\* pending.)
Count(d) ==
  /\ ~counted[d]
  /\ IF Bug = "countchecks"
     THEN phase[d] # "pushed"
     ELSE \/ refusedAt[d] = "arrival"
          \/ refusedAt[d] = "fetch" /\ (discharged[d] \/ Bug = "countundischarged")
  /\ counted' = [counted EXCEPT ![d] = TRUE]
  /\ UNCHANGED <<truth, unsigned, atHand, served, phase, head, rest, refusedAt,
                 answered, unsignedCounted, discharged>>

\* Every step the node can take.
Next == \E d \in Docs : Arrive(d) \/ FetchCar(d) \/ Walk(d) \/ Merge(d) \/ Count(d)

\* A document refused on arrival left no block behind.
INV_ArrivalRefusalStoresNothing ==
  \A d \in Docs : refusedAt[d] = "arrival" => ~head[d] /\ ~rest[d]

\* A document that should be refused and whose CAR a peer serves never has
\* blocks imported: a check refuses it on arrival or on its fetched CAR.
INV_FetchRefusalImportsNothing ==
  \A d \in Docs : truth[d] = "refuse" /\ served[d] => ~rest[d]

\* A document that should be refused is never merged.
INV_RefusedNeverMerged == \A d \in Docs : truth[d] = "refuse" => phase[d] # "merged"

\* A document that should be kept, and is not an unsigned one of a policy
\* collection, is never refused.
INV_KeptIsKept ==
  \A d \in Docs : truth[d] = "keep" /\ ~unsigned[d] => phase[d] # "refused"

\* Nothing of an unsigned document of a policy collection is ever stored or
\* fetched: neither its head nor the rest of its blocks.
INV_UnsignedStoresNothing ==
  \A d \in Docs : unsigned[d] => ~head[d] /\ ~rest[d]

\* Every unsigned refusal on arrival was answered to its sender and counted
\* once, and nothing else was: the count is the number of such documents.
INV_UnsignedRefusalAnsweredAndCounted ==
  /\ \A d \in Docs : answered[d] <=> refusedAt[d] = "unsigned"
  /\ unsignedCounted = Cardinality({d \in Docs : refusedAt[d] = "unsigned"})

\* A counted refusal is settled: the document was refused by one of the two
\* filter checks, none of its CAR's blocks are stored, an arrival refusal
\* left no head either, and a fetch refusal's root is discharged.
INV_CountedIsSettled ==
  \A d \in Docs : counted[d] =>
    /\ phase[d] = "refused"
    /\ refusedAt[d] \in {"arrival", "fetch"}
    /\ ~rest[d]
    /\ (refusedAt[d] = "arrival" => ~head[d])
    /\ (refusedAt[d] = "fetch" => discharged[d])

\* Explore every interleaving.
Spec == Init /\ [][Next]_vars
=============================================================================
