---- MODULE DacPolicyAdd ----
\* The story: a client asks the database to add a DAC policy, the rules that
\* say who may read, update and delete the documents of a collection. The
\* database does it once, in one place, for every way in (HTTP, the CLI, FFI,
\* the embedded node).
\*
\* The policy lives in one of two places. With local ACP the node's own store
\* keeps it. With a remote ACP (Vera, a chain) the remote ACP creates it and
\* gives it its ID; the node then keeps a copy in its own store, because every
\* collection and document that names the policy is checked against that copy.
\*
\* The node also records the DID that added the policy in the body it keeps. A
\* body already held, including a legacy body with no author, is never rewritten:
\* recording the author reads the held body first, and keeps its author when it
\* has one (or its absence). Another caller may store the same policy ID between
\* that read and the write, or the two stores may overlap and conflict. The
\* losing write then adopts the body the node holds and retries, so the first
\* author keeps the policy and the add succeeds.
\*
\* Before anything is stored the database checks, in Go's order, and stops at
\* the first that fails:
\*   1. nac      the caller may add policies on this node;
\*   2. acp      the node runs document ACP at all;
\*   3. creator  someone acts in the request: a policy has a creator;
\*   4. data     the policy text is not empty;
\*   5. valid    the policy parses and is one documents can use.
\* With a remote ACP one more guard follows the remote create:
\*   6. mirror   the node keeps a copy of what the remote ACP created.
\* And the store honours how the caller asked for the ID to be made:
\*   7. seed     a counter names a local ACP's policy, a nonce a remote
\*               ACP's (vera.rs derives the ID from the definition, the
\*               nonce and the creator); the other ACP cannot honour it, so
\*               the request is refused rather than given an ID made another
\*               way. Asking for neither is always taken.
\*
\* Who acts: the caller's request moving through the checks, then the store.
\* Every check's answer, whether the ACP is remote, and whether keeping the
\* copy fails are chosen up front, so the model explores every combination.
\*
\* What must never happen: a policy stored or created for a caller without
\* permission, without a creator (Vera once got an empty one), or that is
\* empty or invalid; a policy created on the remote ACP that is invalid; an
\* ID handed back that the node cannot find in its own store; a refusal
\* reported with a later check's error than Go's; a policy stored or an ID
\* handed back that ignores the counter or nonce the caller asked for; the
\* author a node already holds being rewritten, a body with no author gaining
\* one, a competing writer's author being replaced by the loser's, or a held
\* policy dropped because a re-add of it failed.
\*
\* Code it models (crates/database/db/src/access/dac/mod.rs):
\*   DB::add_dac_policy_as   the whole sequence, for every edge
\*   DB::add_dac_policy_with_counter_as, DB::add_dac_policy_with_nonce_as
\*                           the same, with the caller's counter or nonce
\*   DB::add_policy          checks 1 to 5 in Go's order, then guard 7 and
\*                           the store
\*   parse, build            check 5: the policy's shape and expressions
\*   DacPolicies::record_author  the author recorded from the held body, else the caller
\*   DacPolicies::keep       the local store, adopting the held body on a lost write,
\*                           and guard 6 (policies.rs)
\*   RemotePolicies::add_policy  the remote create (crates/engine/acp/src/policy_lookup.rs, Vera's impl in crates/engine/vera/src/dac.rs)
EXTENDS Naturals, Sequences   \* Seq and indexing, for the checks in Go's order

CONSTANTS
  Enforced,      \* which guards the database really runs (a subset of the seven)
  CreatorFirst,  \* the creator is checked before ACP, as the HTTP handler did
  RewritesAuthor, \* re-registration writes the caller's author over the held body (a bug when TRUE)
  IgnoresWinner, \* a lost write retries with its own body, not the held one (a bug when TRUE)
  DropsCopy      \* a failed keep deletes the copy the node already holds (a bug when TRUE)

\* Only the seven named guards can be enforced.
ASSUME Enforced \subseteq {"nac", "acp", "creator", "data", "valid", "mirror", "seed"}
\* The order switch is a yes or a no.
ASSUME CreatorFirst \in BOOLEAN
\* The author-rewrite switch is a yes or a no.
ASSUME RewritesAuthor \in BOOLEAN
\* So are the retry and the held-copy switches.
ASSUME IgnoresWinner \in BOOLEAN
ASSUME DropsCopy \in BOOLEAN

\* Who a stored body records as its author; "none" is an authorless body.
Authors == {"none", "caller", "rival"}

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
  remote,         \* the ACP is remote (Vera)
  keepFails,      \* keeping the local copy fails
  seed,           \* how the caller asked for the ID: "none", "counter" or "nonce"
  step,           \* "check", then "record", "store"/"retry", then "done"
  reason,         \* the check the request was refused at, or "none"
  remoteCreated,  \* the remote ACP holds the policy
  localCopy,      \* the node's own store holds the policy
  heldAuthor,     \* the author the node's own store holds, or "none"
  copyAtStart,    \* the node's store held the policy when the request began
  heldAtStart,    \* the author the node's store held when the request began
  proposed,       \* the author the request's body records for the store
  rivalWrote,     \* another caller stored the policy before this request's write
  rivalAuthor,    \* the author that caller's body carries: "rival", or "none" for a mirror with no author
  returned        \* the caller got the policy's ID back

\* Every variable, for saying a step leaves them all as they are.
vars == <<permitted, acpOn, hasCreator, hasData, valid, remote, keepFails, seed,
          step, reason, remoteCreated, localCopy, heldAuthor, copyAtStart,
          heldAtStart, proposed, rivalWrote, rivalAuthor, returned>>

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
  /\ remote \in BOOLEAN
  /\ keepFails \in BOOLEAN
  /\ seed \in {"none", "counter", "nonce"}
  /\ step \in {"check", "record", "store", "retry", "done"}
  /\ reason \in {"none", "nac", "acp", "creator", "data", "valid", "seed"}
  /\ remoteCreated \in BOOLEAN
  /\ localCopy \in BOOLEAN
  /\ heldAuthor \in Authors
  /\ copyAtStart \in BOOLEAN
  /\ heldAtStart \in Authors
  /\ proposed \in Authors
  /\ rivalWrote \in BOOLEAN
  /\ rivalAuthor \in {"rival", "none"}
  /\ returned \in BOOLEAN

\* Any request against any node can arrive; nothing is stored yet.
Init ==
  /\ step = "check"
  /\ reason = "none"
  /\ remoteCreated = FALSE
  \* The node may already hold the policy, with an author or an older
  \* authorless body, or hold none. A re-add of a held policy is any request:
  \* its checks may refuse it, its ACP may be off, and its seed may be one the
  \* ACP cannot honour.
  /\ localCopy \in BOOLEAN
  /\ heldAtStart \in Authors
  /\ copyAtStart = localCopy
  /\ localCopy => heldAuthor = heldAtStart
  /\ ~localCopy => heldAuthor = "none"
  /\ permitted \in BOOLEAN
  /\ acpOn \in BOOLEAN
  /\ hasCreator \in BOOLEAN
  /\ hasData \in BOOLEAN
  /\ valid \in BOOLEAN
  /\ remote \in BOOLEAN
  /\ keepFails \in BOOLEAN
  /\ seed \in {"none", "counter", "nonce"}
  /\ proposed = "none"
  /\ rivalWrote = FALSE
  /\ rivalAuthor \in {"rival", "none"}
  /\ returned = FALSE

\* The checks run before anything is stored. The first enforced check that
\* fails ends the request with its error; otherwise the request goes on to the
\* store, even if a check left out would have failed (the bug a RED plants).
Check ==
  /\ step = "check"
  /\ IF First(CheckOrder) # "none"
       THEN /\ reason' = First(CheckOrder) /\ step' = "done"
       ELSE /\ reason' = reason /\ step' = "record"
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, remote,
                 keepFails, seed, remoteCreated, localCopy, heldAuthor,
                 copyAtStart, heldAtStart, proposed, rivalWrote, rivalAuthor, returned>>

\* Whether the ACP can make the ID the way the caller asked: a counter only
\* locally, a nonce only remotely, and neither anywhere.
SeedHonourable ==
  \/ seed = "none"
  \/ seed = "counter" /\ ~remote
  \/ seed = "nonce" /\ remote

\* The request records the author its policy body will carry: the author of the
\* body the store holds, if it holds one (none, for a legacy body), else the
\* caller. The bug a RED plants writes the caller's author over a held body.
Record ==
  /\ step = "record"
  /\ proposed' = IF RewritesAuthor
                   THEN "caller"
                   ELSE IF localCopy THEN heldAuthor ELSE "caller"
  /\ step' = "store"
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, remote,
                 keepFails, seed, reason, remoteCreated, localCopy, heldAuthor,
                 copyAtStart, heldAtStart, rivalWrote, rivalAuthor, returned>>

\* Another caller stores the policy under the same ID after this request read
\* the store and before its write: a body with its author, or a mirror of the
\* remote ACP's with none. The write adopts the held body and retries.
Rival ==
  /\ step = "store"
  /\ ~localCopy
  /\ acpOn
  /\ SeedHonourable
  /\ localCopy' = TRUE
  /\ heldAuthor' = rivalAuthor
  /\ rivalWrote' = TRUE
  /\ step' = "retry"
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, remote,
                 keepFails, seed, reason, remoteCreated, copyAtStart,
                 heldAtStart, proposed, rivalAuthor, returned>>

\* The retrying write runs again with the held body adopted. The bug a RED
\* plants retries with the request's own body, over the winner's.
Retry ==
  /\ step = "retry"
  /\ proposed' = IF IgnoresWinner THEN proposed ELSE heldAuthor
  /\ step' = "store"
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, remote,
                 keepFails, seed, reason, remoteCreated, localCopy, heldAuthor,
                 copyAtStart, heldAtStart, rivalWrote, rivalAuthor, returned>>

\* Whether the node holds the policy after a keep: a failed keep leaves a copy
\* the node already held where it was, as `DacPolicies::keep` never deletes a
\* held body; a successful one holds it. The bug a RED plants drops the held
\* copy when the keep fails.
KeptCopy == IF DropsCopy THEN ~keepFails ELSE localCopy \/ ~keepFails

\* The store. Without ACP, let through, there is nowhere to store, and the
\* request fails. With local ACP the node's store keeps the policy and the ID
\* goes back unless keeping it fails. With a remote ACP the remote creates the
\* policy first; then the node keeps its copy (guard 6) and hands the ID back
\* only once the copy is kept. Without guard 6 the ID goes back with no copy.
\* Guard 7 first refuses a counter on a remote ACP and a nonce on a local
\* one; without it the ACP makes the ID its own way.
Store ==
  /\ step = "store"
  /\ step' = "done"
  /\ IF acpOn /\ "seed" \in Enforced /\ ~SeedHonourable
       THEN /\ reason' = "seed"
            /\ UNCHANGED <<remoteCreated, localCopy, heldAuthor, returned>>
     ELSE IF ~acpOn
       THEN /\ reason' = reason
            /\ UNCHANGED <<remoteCreated, localCopy, heldAuthor, returned>>
     ELSE IF ~remote
       THEN /\ reason' = reason
            /\ localCopy' = KeptCopy
            /\ heldAuthor' = IF keepFails THEN heldAuthor ELSE proposed
            /\ returned' = ~keepFails
            /\ UNCHANGED remoteCreated
     ELSE IF "mirror" \in Enforced
       THEN /\ reason' = reason
            /\ remoteCreated' = TRUE
            /\ localCopy' = KeptCopy
            /\ heldAuthor' = IF keepFails THEN heldAuthor ELSE proposed
            /\ returned' = ~keepFails
     ELSE /\ reason' = reason
          /\ remoteCreated' = TRUE
          /\ returned' = TRUE
          /\ UNCHANGED <<localCopy, heldAuthor>>
  /\ UNCHANGED <<permitted, acpOn, hasCreator, hasData, valid, remote,
                 keepFails, seed, copyAtStart, heldAtStart, proposed, rivalWrote, rivalAuthor>>

\* Each step of a request is one of the checks, record, rival, retry or store.
Next == Check \/ Record \/ Rival \/ Retry \/ Store

\* A finished request stays finished.
Done == step = "done" /\ UNCHANGED vars

\* A request starts in Init and then only checks, records, races, retries, stores
\* or stays finished.
Spec == Init /\ [][Next \/ Done]_vars

\* Whether the policy exists anywhere.
Stored == remoteCreated \/ localCopy

\* Whether this request created the policy somewhere: a policy the node held
\* when it began was made by an earlier request, which these checks ruled on.
StoredHere == remoteCreated \/ (localCopy /\ ~copyAtStart)

\* No policy is stored or created for a caller without the permission.
INV_NoPolicyWithoutPermission == StoredHere => permitted

\* No policy is stored or created without a creator.
INV_NoPolicyWithoutCreator == StoredHere => hasCreator

\* No policy is stored or created that is empty or invalid; the remote ACP
\* never sees an invalid one.
INV_NoInvalidPolicy == StoredHere => (hasData /\ valid)

\* No policy exists on a node that runs without document ACP.
INV_NoPolicyWithoutAcp == StoredHere => acpOn

\* An ID handed back names a policy the node's own store holds, so the
\* collections and documents that name it can be checked.
INV_ReturnedIsKeptLocally == returned => localCopy

\* A policy this request stores, and an ID it hands back, are only as the
\* caller asked: a counter's by the local ACP, a nonce's by the remote one. A
\* policy the node held already was made by an earlier request.
INV_SeedHonoured == (StoredHere \/ returned) => SeedHonourable

\* A copy the node holds, or a competing writer stored, is never lost: a
\* failed keep, a retry and a re-add leave it.
INV_CopyKept == (copyAtStart \/ rivalWrote) => localCopy

\* A request that was not refused and got no ID back failed only because
\* keeping the policy failed, which it reports: none fails silently.
INV_NoSilentFailure ==
  (step = "done" /\ reason = "none" /\ ~returned) => (acpOn /\ keepFails)

\* A body the node already held when the add began keeps the author it had,
\* including a legacy body with no author; re-registration never rewrites it.
INV_AuthorPreserved ==
  (copyAtStart /\ localCopy) => heldAuthor = heldAtStart

\* A competing writer that stores first keeps the policy: the add adopts the
\* held body, so the held author is that winner's author, or none when the
\* winner's body had none.
INV_RivalAuthorWins ==
  (rivalWrote /\ localCopy /\ step = "done") => heldAuthor = rivalAuthor

\* A refused request reports the first failing check in Go's order; it is
\* refused for its counter or nonce only once every one of Go's checks passed.
INV_GoOrder ==
  /\ (step = "done" /\ reason \notin {"none", "seed"}) => reason = First(GoOrder)
  /\ reason = "seed" => First(GoOrder) = "none"
====
