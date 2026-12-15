---- MODULE DacPolicyAdd ----
\* The story: a client asks the database to add a DAC policy, the rules that
\* say who may read, update and delete the documents of a collection. The
\* database does it once, in one place, for every way in (HTTP, the CLI, FFI,
\* the embedded node).
\*
\* The node's own store keeps the policy.
\*
\* Before anything is stored the database checks, in Go's order, and stops at
\* the first that fails:
\*   1. nac      the caller may add policies on this node;
\*   2. acp      the node runs document ACP at all;
\*   3. creator  someone acts in the request: a policy has a creator;
\*   4. data     the policy text is not empty;
\*   5. valid    the policy parses and is one documents can use.
\*
\* Who acts: the caller's request moving through the checks, then the store.
\* Every check's answer, and whether keeping the policy fails, are chosen up
\* front, so the model explores every combination.
\*
\* What must never happen: a policy stored for a caller without permission,
\* without a creator, or that is empty or invalid; a request that fails
\* without saying so; a refusal reported with a later check's error than Go's.
\*
\* Code it models (crates/database/db/src/access/dac/mod.rs):
\*   DB::add_dac_policy_as   the whole sequence, for every edge
\*   DB::add_dac_policy_with_counter_as
\*                           the same, with the caller's counter
\*   DB::add_policy          checks 1 to 5 in Go's order, then the store
\*   parse, build            check 5: the policy's shape and expressions
\*   DB::publish_genesis     the store (publish.rs): it signs the policy's
\*                           first revision and stores it with the policy;
\*                           a node with no key to sign it fails there, as
\*                           a failing store does (keepFails)
EXTENDS Naturals, Sequences   \* Seq and indexing, for the checks in Go's order

CONSTANTS
  Enforced,     \* which checks the database really runs (a subset of the five)
  CreatorFirst  \* the creator is checked before ACP, as the HTTP handler did

\* Only the five named checks can be enforced.
ASSUME Enforced \subseteq {"nac", "acp", "creator", "data", "valid"}
\* The order switch is a yes or a no.
ASSUME CreatorFirst \in BOOLEAN

\* The checks before the store, in Go's order.
GoOrder == <<"nac", "acp", "creator", "data", "valid">>

\* The order the database runs checks 1 to 5 in: Go's, or with the creator
\* moved ahead of ACP.
CheckOrder ==
  IF CreatorFirst
    THEN <<"nac", "creator", "acp", "data", "valid">>
    ELSE GoOrder

VARIABLES
  permitted,      \* the caller holds the add-policy permission
  acpOn,          \* the node runs document ACP
  hasCreator,     \* an identity acts in the request
  hasData,        \* the policy text is not empty
  valid,          \* the policy parses and documents can use it
  keepFails,      \* keeping the policy fails
  step,           \* "check", then "store", then "done"
  reason,         \* the check the request was refused at, or "none"
  localCopy,      \* the node's own store holds the policy
  returned        \* the caller got the policy's ID back

\* Every variable, for saying a step leaves them all as they are.
vars == <<permitted, acpOn, hasCreator, hasData, valid, keepFails,
          step, reason, localCopy, returned>>

\* Whether check `c` passes for this request.
Passes(c) ==
  CASE c = "nac"     -> permitted
    [] c = "acp"     -> acpOn
    [] c = "creator" -> hasCreator
    [] c = "data"    -> hasData
    [] c = "valid"   -> valid

\* The positions in `order` of the checks that are enforced and fail.
Failing(order) == {i \in 1..Len(order) : order[i] \in Enforced /\ ~Passes(order[i])}

\* The first enforced check that fails, in `order`; "none" if all pass.
First(order) ==
  IF Failing(order) = {} THEN "none"
  \* the failing position no other failing position comes before
  ELSE order[CHOOSE i \in Failing(order) : \A j \in Failing(order) : i <= j]

\* Every variable holds a value of the shape it should.
TypeOK ==
  /\ permitted \in BOOLEAN
  /\ acpOn \in BOOLEAN
  /\ hasCreator \in BOOLEAN
  /\ hasData \in BOOLEAN
  /\ valid \in BOOLEAN
  /\ keepFails \in BOOLEAN
  /\ step \in {"check", "store", "done"}
  /\ reason \in {"none", "nac", "acp", "creator", "data", "valid"}
  /\ localCopy \in BOOLEAN
  /\ returned \in BOOLEAN

\* Any request against any node can arrive; nothing is stored yet.
Init ==
  /\ permitted \in BOOLEAN
  /\ acpOn \in BOOLEAN
  /\ hasCreator \in BOOLEAN
  /\ hasData \in BOOLEAN
  /\ valid \in BOOLEAN
  /\ keepFails \in BOOLEAN
  /\ step = "check"
  /\ reason = "none"
  /\ localCopy = FALSE
  /\ returned = FALSE

\* The checks run before anything is stored. The first enforced check that
\* fails ends the request with its error; otherwise the request goes on to the
\* store, even if a check left out would have failed (the bug a RED plants).
Check ==
  /\ step = "check"
  /\ IF First(CheckOrder) # "none"
       THEN /\ reason' = First(CheckOrder) /\ step' = "done"
       ELSE /\ reason' = reason /\ step' = "store"
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, keepFails,
                 localCopy, returned>>

\* The store. Without ACP, let through, there is nowhere to store, and the
\* request fails. With ACP the node's store keeps the policy and the ID goes
\* back unless keeping it fails.
Store ==
  /\ step = "store"
  /\ step' = "done"
  /\ reason' = reason
  /\ IF ~acpOn
       THEN UNCHANGED <<localCopy, returned>>
       ELSE /\ localCopy' = ~keepFails
            /\ returned' = ~keepFails
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, keepFails>>

\* Each step of a request is one of the two.
Next == Check \/ Store

\* A finished request stays finished.
Done == step = "done" /\ UNCHANGED vars

\* A request starts in Init and then only checks, stores or stays finished.
Spec == Init /\ [][Next \/ Done]_vars

\* Whether the policy exists.
Stored == localCopy

\* No policy is stored for a caller without the permission.
INV_NoPolicyWithoutPermission == Stored => permitted

\* No policy is stored without a creator.
INV_NoPolicyWithoutCreator == Stored => hasCreator

\* No policy is stored that is empty or invalid.
INV_NoInvalidPolicy == Stored => (hasData /\ valid)

\* No policy exists on a node that runs without document ACP.
INV_NoPolicyWithoutAcp == Stored => acpOn

\* A request that was not refused and got no ID back failed only because
\* keeping the policy failed, which it reports: none fails silently.
INV_NoSilentFailure ==
  (step = "done" /\ reason = "none" /\ ~returned) => (acpOn /\ keepFails)

\* A refused request reports the first failing check in Go's order.
INV_GoOrder == (step = "done" /\ reason # "none") => reason = First(GoOrder)
====
