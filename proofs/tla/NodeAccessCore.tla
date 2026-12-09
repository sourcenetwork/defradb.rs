---- MODULE NodeAccessCore ----
\* The story, in plain words.
\*
\* Node access control (NAC) is on. A caller asks the node to do something:
\* write a document, or open a subscription that streams documents. The
\* request can arrive through the embedded node (in process, FFI) or over
\* HTTP, and it can run on its own (autocommit) or inside a transaction the
\* caller opened first (an explicit transaction).
\*
\* Whichever way it comes, one place decides whether the caller may do it:
\* the database core. It walks the permissions the operation needs in Go's
\* order (`get-collection` first, then the write's own) and refuses with the
\* first one the caller lacks. The node's own identity holds every
\* permission. Inside an explicit transaction the core reads the grants in
\* that transaction, so a revoke that commits before the transaction does
\* makes the transaction's commit fail and the request is decided again.
\*
\* No surface checks on its own: an HTTP-only check would let the embedded
\* node skip it, and a surface's own copy of the check would answer
\* differently from the core (it forgets that the node holds everything).
\*
\* A subscription is a read. A refused subscription sends its refusal as its
\* only result and ends: it never streams a document afterwards.
\*
\* While requests run, the node owner may revoke one permission.
\*
\* What must never happen:
\*   1. A write lands for a caller that lacks a permission it needs at the
\*      moment it lands. (INV_NoEffectWithoutPermission)
\*   2. A request gets any answer but the core's, on the grants its
\*      transaction reads: the same for every surface and for autocommit and
\*      an explicit transaction alike. (INV_OneDecision)
\*   3. A refused subscription streams anything after its refusal.
\*      (INV_RefusedStreamEnds)
\*
\* The Rust code this models:
\*   - the one decision, autocommit     crates/database/db/src/access/nac.rs DB::check_node_access_as
\*   - the one decision, in a           crates/database/db/src/access/nac.rs DB::check_node_access_in_txn,
\*     transaction                        DB::decide_node_permissions_in_txn (Go's order in one evaluation);
\*                                       crates/database/db/src/txn/registry/mod.rs
\*                                       DbTransactionRegistry::check_node_access_in_txn_as;
\*                                       crates/database/db/src/txn/registry/lifecycle.rs
\*                                       TransactionRegistry::check_node_access_as (txn or autocommit)
\*   - a GraphQL request, autocommit    crates/engine/query/src/runner/executor.rs check_nac,
\*                                       permission_for_operation (asks the registry, so the
\*                                       runner of every surface gets the core's answer)
\*   - a GraphQL request in an          crates/engine/query/src/runner/turn.rs QueryRunner::lent,
\*     explicit transaction               turn_node_permission; crates/database/db/src/read/lensed/fetcher/mod.rs
\*                                       LensedDocFetcher::check_node_permissions (the core's
\*                                       decide_node_permissions_in_txn, node identity included)
\*   - a REST document read             crates/engine/query/src/rest/operations.rs
\*                                       RestOperationsImpl::check_read_access
\*   - signed block material            crates/database/db/src/block/verify.rs
\*                                       authorized_signed_block_bytes_as, check_signature_access
\*   - the HTTP surface, which only     crates/surfaces/http/src/auth_middleware.rs auth_middleware;
\*     authenticates                      crates/surfaces/http/src/query_context.rs check_node_access
\*   - a refused subscription ends      crates/engine/query/src/runner/executor.rs check_nac
\*                                       (with_invalid_request on a refusal);
\*                                       crates/engine/query/src/subscription.rs OpenFailure::Invalid
EXTENDS Naturals, Sequences, TLC

CONSTANTS
  a,      \* a caller granted both permissions
  b,      \* a caller granted only the write's own permission
  node,   \* the node's own identity: granted nothing, holds everything
  Bug     \* "None" for the real code; otherwise the guard a RED config breaks

\* The two permissions in play.
Get == "get-collection"            \* reading the collection
Own == "own"                       \* the write's own permission (update-document, ...)

\* Everyone who sends requests.
Callers == {a, b, node}
\* What a request does: write a document, or open a subscription.
Kinds == {"write", "subscribe"}
\* Where it arrives: the embedded node (in process, FFI) or HTTP.
Surfaces == {"embedded", "http"}
\* How it runs: on its own, or in a transaction the caller opened first.
Modes == {"auto", "txn"}

\* The permissions an operation needs, in Go's order: a write reads its
\* collection first, then needs its own; a subscription only reads.
Need(k) == IF k = "write" THEN <<Get, Own>> ELSE <<Get>>

\* Whether w holds p in grants g; with `bypass`, the node holds everything,
\* as the core decides. A check without it forgets the node.
Holds(w, g, p, bypass) == (bypass /\ w = node) \/ p \in g

\* The first permission of `order` that w lacks in g, or "none".
FirstMissing(w, g, order, bypass) ==
  IF \E i \in 1..Len(order) : ~Holds(w, g, order[i], bypass)         \* something is missing
  THEN order[CHOOSE i \in 1..Len(order) :                            \* the earliest missing one
                 /\ ~Holds(w, g, order[i], bypass)
                 /\ \A j \in 1..(i - 1) : Holds(w, g, order[j], bypass)]
  ELSE "none"                                                        \* holds them all

\* The core's answer for caller w doing k on grants g: the one decision.
Core(w, g, k) == FirstMissing(w, g, Need(k), TRUE)

VARIABLES
  grants,     \* what each caller is granted now (the node: nothing)
  revoked,    \* how many revokes have committed, to keep the model finite
  phase,      \* per caller: "idle", "begun", "decided", "streaming", "ended" or "done"
  kind,       \* per caller: what its request does
  surface,    \* per caller: where its request arrived
  mode,       \* per caller: autocommit or an explicit transaction
  snap,       \* per caller: its grants as its transaction reads them
  ver,        \* per caller: the revoke count when its transaction read the grants
  tracked,    \* per caller: TRUE when its transaction's commit validates that read
  decision,   \* per caller: "none", "ok", or the permission its refusal names
  bad,        \* TRUE once a write landed for a caller lacking a permission
  diverged,   \* TRUE once a request got an answer other than the core's
  leak        \* TRUE once a refused subscription streamed something

vars == <<grants, revoked, phase, kind, surface, mode, snap, ver, tracked,
          decision, bad, diverged, leak>>

TypeOK ==
  /\ grants \in [Callers -> SUBSET {Get, Own}]                       \* grants are sets of permissions
  /\ revoked \in 0..1                                                \* at most one revoke
  /\ phase \in [Callers -> {"idle", "begun", "decided", "streaming", "ended", "done"}]  \* each request's step
  /\ kind \in [Callers -> Kinds]                                     \* what each request does
  /\ surface \in [Callers -> Surfaces]                               \* where each arrived
  /\ mode \in [Callers -> Modes]                                     \* how each runs
  /\ snap \in [Callers -> SUBSET {Get, Own}]                         \* what each transaction read
  /\ ver \in [Callers -> 0..1]                                       \* when it read it
  /\ tracked \in [Callers -> BOOLEAN]                                \* whether the commit validates it
  /\ decision \in [Callers -> {"none", "ok", Get, Own}]              \* each request's answer
  /\ bad \in BOOLEAN                                                 \* the landed-without-permission flag
  /\ diverged \in BOOLEAN                                            \* the other-answer flag
  /\ leak \in BOOLEAN                                                \* the refused-stream flag

Init ==
  /\ grants = (a :> {Get, Own}) @@ (b :> {Own}) @@ (node :> {})      \* a both, b the write's only, the node nothing
  /\ revoked = 0                                                     \* nothing revoked yet
  /\ phase = [r \in Callers |-> "idle"]                              \* no request running
  /\ kind = [r \in Callers |-> "write"]                              \* placeholders until a request begins
  /\ surface = [r \in Callers |-> "embedded"]                        \* placeholder
  /\ mode = [r \in Callers |-> "auto"]                               \* placeholder
  /\ snap = [r \in Callers |-> {}]                                   \* placeholder
  /\ ver = [r \in Callers |-> 0]                                     \* placeholder
  /\ tracked = [r \in Callers |-> TRUE]                              \* placeholder
  /\ decision = [r \in Callers |-> "none"]                           \* nothing decided
  /\ bad = FALSE                                                     \* nothing landed wrongly
  /\ diverged = FALSE                                                \* every answer so far is the core's
  /\ leak = FALSE                                                    \* no refused stream streamed

\* Caller r sends a request doing k over surface s in mode m. An explicit
\* transaction is opened now and reads the grants as they are now; a
\* subscription never runs in one.
Begin(r, k, s, m) ==
  /\ phase[r] = "idle"                                               \* r has no request running
  /\ (k = "subscribe" => m = "auto")                                 \* subscriptions run on their own
  /\ phase' = [phase EXCEPT ![r] = "begun"]                          \* the request is in
  /\ kind' = [kind EXCEPT ![r] = k]                                  \* remember what it does
  /\ surface' = [surface EXCEPT ![r] = s]                            \* where it came from
  /\ mode' = [mode EXCEPT ![r] = m]                                  \* and how it runs
  /\ snap' = [snap EXCEPT ![r] = grants[r]]                          \* the transaction's view of r's grants
  /\ ver' = [ver EXCEPT ![r] = revoked]                              \* taken at this revoke count
  /\ UNCHANGED <<grants, revoked, tracked, decision, bad, diverged, leak>>

\* The request is decided. Autocommit opens its transaction here, so it
\* reads the grants as they are now; an explicit transaction reads what it
\* saw when it opened. The core decides, unless a RED config breaks it.
Decide(r) ==
  /\ phase[r] = "begun"                                              \* r's request waits for its decision
  /\ LET k == kind[r]                                                \* what it does
         s == surface[r]                                             \* where it came from
         inTxn == mode[r] = "txn"                                    \* whether it runs in an explicit transaction
         \* RED TxnReadsOutside: the explicit transaction's check reads the
         \* grants outside it, so its commit does not validate that read.
         outside == inTxn /\ Bug = "TxnReadsOutside"
         \* What the check reads: the transaction's view, or (autocommit,
         \* or a read outside the transaction) the grants as they are now.
         view == IF inTxn /\ ~outside THEN snap[r] ELSE grants[r]
         \* The core checks, unless RED SurfaceOnlyCheck moved the check to
         \* the HTTP surface, or RED TxnSkipsCheck skips it in a transaction.
         coreRuns == /\ Bug # "SurfaceOnlyCheck"
                     /\ ~(inTxn /\ Bug = "TxnSkipsCheck")
         \* RED SurfaceOnlyCheck: only HTTP checks, the embedded node does not.
         surfaceRuns == Bug = "SurfaceOnlyCheck" /\ s = "http"
         \* RED TxnNoNodeBypass: in a transaction the check forgets the node.
         bypass == ~(inTxn /\ Bug = "TxnNoNodeBypass")
         \* What the checks that run find missing.
         core == IF coreRuns \/ surfaceRuns
                   THEN FirstMissing(r, view, Need(k), bypass)
                   ELSE "none"
         \* RED RunnerOwnCheck: the HTTP server's query runner keeps its own
         \* copy of the check, which forgets the node, and asks it first.
         copy == IF Bug = "RunnerOwnCheck" /\ s = "http" /\ ~inTxn
                   THEN FirstMissing(r, view, Need(k), FALSE)
                   ELSE "none"
         \* The refusal the caller hears: the first check that refused.
         missing == IF copy # "none" THEN copy ELSE core
     IN
       /\ decision' = [decision EXCEPT ![r] = IF missing = "none" THEN "ok" ELSE missing]  \* the answer
       /\ diverged' = (diverged \/ missing # Core(r, view, k))       \* it must be the core's, on what was read
       /\ snap' = [snap EXCEPT ![r] = view]                          \* what the decision read
       /\ ver' = [ver EXCEPT ![r] = IF inTxn THEN ver[r] ELSE revoked]  \* autocommit read it now
       /\ tracked' = [tracked EXCEPT ![r] = ~outside]                \* only a read in the transaction is validated
  /\ phase' = [phase EXCEPT ![r] = "decided"]                        \* the decision is made
  /\ UNCHANGED <<grants, revoked, kind, surface, mode, bad, leak>>

\* An allowed write commits. If a revoke committed after its transaction
\* read the grants, and that read is validated, the commit fails and the
\* caller sends the request again. Otherwise the write lands.
Commit(r) ==
  /\ phase[r] = "decided"                                            \* r was decided
  /\ kind[r] = "write"                                               \* and writes
  /\ decision[r] = "ok"                                              \* and was allowed
  /\ IF tracked[r] /\ ver[r] # revoked                               \* the grants it read changed
       THEN /\ phase' = [phase EXCEPT ![r] = "idle"]                 \* the commit fails; r asks again
            /\ UNCHANGED bad                                         \* nothing landed
       ELSE /\ phase' = [phase EXCEPT ![r] = "done"]                 \* the write lands
            /\ bad' = (bad \/ Core(r, grants[r], "write") # "none")  \* landing without the grants is the bug
  /\ UNCHANGED <<grants, revoked, kind, surface, mode, snap, ver, tracked, decision, diverged, leak>>

\* An allowed subscription opens its stream.
Open(r) ==
  /\ phase[r] = "decided"                                            \* r was decided
  /\ kind[r] = "subscribe"                                           \* and subscribes
  /\ decision[r] = "ok"                                              \* and was allowed
  /\ phase' = [phase EXCEPT ![r] = "streaming"]                      \* documents may flow
  /\ UNCHANGED <<grants, revoked, kind, surface, mode, snap, ver, tracked, decision, bad, diverged, leak>>

\* A refused request answers its refusal. A refused subscription sends it
\* as its only result and ends; RED SubscriptionKeepsOpen keeps the stream.
Refuse(r) ==
  /\ phase[r] = "decided"                                            \* r was decided
  /\ decision[r] \in {Get, Own}                                      \* and refused
  /\ phase' = [phase EXCEPT ![r] =
                 IF kind[r] = "write" THEN "done"                    \* a refused write is over
                 ELSE IF Bug = "SubscriptionKeepsOpen" THEN "streaming"  \* RED: the stream stays
                 ELSE "ended"]                                       \* the refusal ends the stream
  /\ UNCHANGED <<grants, revoked, kind, surface, mode, snap, ver, tracked, decision, bad, diverged, leak>>

\* A streaming subscription sends a document. Sending one after a refusal
\* is the bug.
Stream(r) ==
  /\ phase[r] = "streaming"                                          \* r's stream is open
  /\ ~leak                                                           \* nothing new to record once flagged
  /\ decision[r] # "ok"                                              \* only a refused stream changes anything
  /\ leak' = TRUE                                                    \* it streamed after its refusal
  /\ UNCHANGED <<grants, revoked, phase, kind, surface, mode, snap, ver, tracked, decision, bad, diverged>>

\* The node owner revokes permission p from caller r, once. It commits at
\* once; transactions that read r's old grants are now stale.
Revoke(r, p) ==
  /\ revoked = 0                                                     \* one revoke keeps the model small
  /\ p \in grants[r]                                                 \* r holds p
  /\ grants' = [grants EXCEPT ![r] = @ \ {p}]                        \* p is gone
  /\ revoked' = 1                                                    \* count it
  /\ UNCHANGED <<phase, kind, surface, mode, snap, ver, tracked, decision, bad, diverged, leak>>

Next ==
  \/ \E r \in Callers, k \in Kinds, s \in Surfaces, m \in Modes : Begin(r, k, s, m)  \* a request arrives
  \/ \E r \in Callers : Decide(r) \/ Commit(r) \/ Open(r) \/ Refuse(r) \/ Stream(r)  \* its later steps
  \/ \E r \in {a, b}, p \in {Get, Own} : Revoke(r, p)                \* a concurrent revoke

Spec == Init /\ [][Next]_vars

\* Promise 1: no write lands for a caller that lacks, as it lands, a
\* permission the core asks for.
INV_NoEffectWithoutPermission == ~bad

\* Promise 2: every request, on every surface, autocommit or in an explicit
\* transaction, gets the core's answer on the grants it read.
INV_OneDecision == ~diverged

\* Promise 3: a refused subscription never streams after its refusal.
INV_RefusedStreamEnds == ~leak
====
