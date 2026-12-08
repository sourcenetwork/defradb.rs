---- MODULE NacOrder ----
\* The story, in plain words.
\*
\* Node access control (NAC) is on. Callers ask the node to write a
\* document (add, update, delete, truncate). Go reads the collection first,
\* and that read is itself checked: `get-collection`. Only then does Go check
\* the write's own permission. So a caller needs both, and a caller holding
\* neither is told it lacks `get-collection`, the first one Go checks.
\*
\* A caller may also name no identity. Go's in-process client then acts as no
\* one: the wildcard, which holds only what was granted to everyone. It never
\* acts as the node, which holds every permission.
\*
\* A request may be checked twice. Before it runs, the database core's
\* autocommit check (which the query runner asks for every GraphQL request,
\* whichever surface it came from) reads an in-memory snapshot of the node's
\* grants: `get-collection` first, then the write's own permission. Its
\* refusal has to name Go's first missing permission too. Each identity's
\* permissions were decided when the snapshot was built, so this check is one
\* step here. A write the core makes directly is checked only in its
\* transaction.
\*
\* That snapshot is a copy. A revoke commits to storage first; the node then
\* builds a fresh copy and swaps it in, and only then does the revoke return
\* to whoever asked for it. So there is a window: a request whose edge check
\* runs between the revoke's commit and the swap still sees the old grants.
\* Its write is safe anyway, because the database checks again inside the
\* transaction. What the window may never do is outlive the revoke's return:
\* a request that starts after the revoke has returned is checked against the
\* new grants.
\*
\* Whoever asked for the revoke may also give up on it after it committed and
\* before the swap: their future is dropped, so the swap never runs. The
\* write's guard then withdraws the copy, and the edge reads storage until
\* the next write's swap. A request that starts after the drop is checked
\* against the new grants too.
\*
\* While a request runs, the node owner may revoke a permission. defradb.rs
\* decides both permissions together, in one call, inside the write's
\* transaction (one step here, as in the code), and regolith validates those
\* reads at commit, so a revoke that lands first sends the attempt round
\* again, where it is decided anew.
\*
\* What must never happen:
\*   1. A write commits for a caller that lacks either permission at commit.
\*      (INV_NoEffectWithoutPermission)
\*   2. A refusal names any permission but the first one, in Go's order, the
\*      caller lacks. (INV_RefusalNamesGoFirst)
\*   3. An edge check that runs after a revoke has returned, or after its
\*      caller dropped it, decides on grants from before it.
\*      (INV_EdgeSeesReturnedRevoke)
\*
\* The Rust code this models:
\*   - the order                         crates/engine/acp/src/nac/permission.rs NodePermission::go_order
\*   - the order decided in one          crates/engine/acp/src/nac/node_acp/operations.rs NodeACP::check_in_order;
\*     evaluation, first missing first     crates/building-blocks/zanzibar/src/engine/mod.rs
\*                                       PermissionEngine::check_in_order
\*   - the checks, before and inside     crates/database/db/src/access/nac.rs DB::check_node_access_as,
\*     the transaction                     DB::check_node_access_in_txn, DB::check_node_permissions_in_txn;
\*                                       crates/database/db/src/nac/trait_impl.rs NacManager::decide_in_txn
\*   - the write paths that call them    crates/database/db/src/write/doc.rs create_as, update_as, delete_as;
\*                                       crates/database/db/src/write/autocommit/batch.rs check_attempt_node_access;
\*                                       crates/database/db/src/collection/ops/truncate/mod.rs DB::truncate_target;
\*                                       crates/database/db/src/txn/registry/indexes.rs check_access_in
\*                                       (an index or encrypted index created, listed or
\*                                       dropped in a transaction);
\*                                       crates/database/db/src/collection/encrypted_index.rs
\*                                       DB::add_encrypted_index_as, DB::delete_encrypted_index_as,
\*                                       DB::encrypted_indexes_as, DB::all_encrypted_indexes_as
\*                                       (an encrypted index changed or listed outside one,
\*                                       checked in that operation's transaction)
\*   - a write in an explicit            crates/engine/query/src/runner/turn.rs
\*     transaction, whose refusal          QueryRunner::refused_by_node_access, lent_node_permission:
\*                                         decides go_order in one call,
\*     names the first missing one         names the first missing permission, never
\*                                         answers empty
\*   - the caller with no identity       crates/entry-points/defra-node/src/ops/request.rs Node::admitted_caller
\*   - the pre-check on the snapshot     crates/database/db/src/access/nac.rs DB::check_node_access_as,
\*                                       asked by crates/engine/query/src/runner/executor.rs check_nac
\*                                       (every surface's runner; the HTTP server only
\*                                       authenticates: NodeAccessCore.tla);
\*                                       crates/database/db/src/nac/mod.rs NacManager::decide
\*                                       (the order in one evaluation, as inside the transaction)
\*   - the edge snapshot and its swap    crates/database/db/src/nac/edge.rs NacManager::refresh_edge,
\*                                       EdgeGrants::publish, NacManager::refresh_edge_on_commit
\*                                       (only after a NAC write: NacEdgeRefreshOnWrite.tla);
\*   - the withdraw when a write is      crates/database/db/src/nac/edge.rs RefreshGuard (drop),
\*     dropped after its commit            NacManager::refresh_guard, reload_after_commit;
\*                                       crates/database/db/src/nac/mod.rs NacManager::initialize,
\*                                       enable, purge;
\*   - the edge's decision, one lookup   crates/database/db/src/nac/edge.rs EdgeSnapshot::check, check_all,
\*     per permission                      decide, held (each identity's permissions, decided ahead by the
\*                                       engine while yielding cooperatively; FirstMissingIn(snap, ...) is
\*                                       that lookup);
\*                                       crates/engine/acp/src/nac/node_acp/snapshot.rs NodeACP::copy_into;
\*                                       crates/database/db/src/nac/write.rs NacManager::in_write
\* HTTP operation traits return HttpError and delegate to private _message
\* helpers containing their original bodies. Routes unwrap only that legacy
\* relay before the existing status mapping. No transaction, authority, index
\* work, permission order or publication step moves.
\* NodeACP::transact in crates/engine/acp/src/nac/node_acp/transaction.rs owns only
\* the outer ACP error and forwards the caller's typed value or refusal. The
\* same callback, future and payload boxes move from crates/database/db/src/nac/write.rs
\* NacManager::in_write to that facade, once each. ZanzibarStore::transact keeps
\* its dyn-compatible caller-owned boxes. Downcasts happen without a new await.
\* A bad committed value becomes ScopeValueType: the DB's armed RefreshGuard
\* still withdraws the edge snapshot. A bad refusal becomes ScopeRefusalType:
\* the DB disarms the guard as before, since nothing committed. Other errors,
\* conflicts, no-scope outcomes, reload, publication and refresh are unchanged.
\* No retry, store call, callback, transaction or authority decision moves.
EXTENDS Naturals, Sequences, TLC

CONSTANTS
  a, b, c,   \* named callers: a holds both permissions, b only the write's, c none
  anon,      \* a caller that names no identity
  node,      \* the node's own identity, which holds every permission
  Bug        \* "None" for the real code; otherwise the guard a RED config breaks
             \* (RED StaleEdge: a revoke returns before the edge snapshot is swapped;
             \*  RED NoWithdraw: a revoke dropped after its commit leaves the old copy)

\* The two permissions a document write needs.
Get == "get-collection"            \* reading the collection
Own == "own"                       \* the write's own permission (update-document, ...)
\* Go's order: the collection read first, then the write's own.
GoOrder == <<Get, Own>>
\* The order the code checks in. RED OwnFirst swaps it; RED SkipGet drops the read.
Order == CASE Bug = "OwnFirst" -> <<Own, Get>>
           [] Bug = "SkipGet"  -> <<Own>>
           [] OTHER            -> GoOrder

\* The order the pre-check walks: `get-collection`, then the write's own
\* permission (NodePermission::go_order). RED EdgeOwnOnly checks only the
\* write's own permission, as the HTTP edge did before it read the
\* collection first.
EdgeOrder == IF Bug = "EdgeOwnOnly" THEN <<Own>> ELSE GoOrder

\* How a request reaches the core: through the runner, which pre-checks it on
\* the snapshot (`prechecked`), or as a direct core write (`direct`).
Surfaces == {"direct", "prechecked"}

\* Everyone who can send a request.
Requesters == {a, b, c, anon}

\* Who a request acts as. With no identity it is the wildcard (anon's grants);
\* RED AnonAsNode makes it the node, as the old in-process default did.
Acting(r) == IF r = anon /\ Bug = "AnonAsNode" THEN node ELSE r

VARIABLES
  grants,     \* what each requester holds now (anon: what the wildcard holds)
  snap,       \* the edge's in-memory copy of grants, swapped after a write
  acked,      \* TRUE once the revoke has returned to whoever asked for it
  dropped,    \* TRUE once whoever asked for the revoke gave up on it after its commit
  live,       \* TRUE while the copy is withdrawn: the edge reads storage instead
  stale,      \* TRUE once an edge check after that return, or that drop, used old grants
  checked,    \* per requester, the decision its attempt read: "idle", "ok" or a missing permission
  revoked,    \* how many revokes have happened, to keep the model finite
  bad,        \* TRUE once a write committed for a caller lacking a permission
  wrong       \* TRUE once a refusal named a permission Go would not

vars == <<grants, snap, acked, dropped, live, stale, checked, revoked, bad, wrong>>

\* What the edge decides on: storage while the copy is withdrawn, else the copy.
EdgeView == IF live THEN grants ELSE snap

\* Whether identity w holds permission p in grants g: the node holds everything.
HoldsIn(g, w, p) == w = node \/ p \in g[w]

\* The first permission of `order` that w lacks in grants g, or "none".
FirstMissingIn(g, w, order) ==
  IF \E i \in 1..Len(order) : ~HoldsIn(g, w, order[i])              \* something is missing
  THEN order[CHOOSE i \in 1..Len(order) :                            \* the earliest missing one
                 /\ ~HoldsIn(g, w, order[i])
                 /\ \A j \in 1..(i - 1) : HoldsIn(g, w, order[j])]
  ELSE "none"                                                        \* holds them all

\* The first permission of `order` that w lacks in the committed grants.
FirstMissing(w, order) == FirstMissingIn(grants, w, order)

TypeOK ==
  /\ grants \in [Requesters -> SUBSET {Get, Own}]                    \* grants are sets of permissions
  /\ snap \in [Requesters -> SUBSET {Get, Own}]                      \* so is the edge's copy
  /\ acked \in BOOLEAN                                               \* the revoke returned
  /\ dropped \in BOOLEAN                                             \* the revoke was given up on
  /\ live \in BOOLEAN                                                \* the copy is withdrawn
  /\ stale \in BOOLEAN                                               \* the stale-edge flag
  /\ checked \in [Requesters -> {"idle", "ok", Get, Own}]            \* each attempt's decision
  /\ revoked \in 0..1                                                \* at most one revoke
  /\ bad \in BOOLEAN                                                 \* the bad-commit flag
  /\ wrong \in BOOLEAN                                               \* the wrong-refusal flag

Init ==
  /\ grants = (a :> {Get, Own}) @@ (b :> {Own}) @@ (c :> {}) @@ (anon :> {})  \* a has both, b the write's, c and the wildcard none
  /\ snap = grants                                                  \* startup builds the first copy
  /\ acked = FALSE                                                  \* no revoke has returned
  /\ dropped = FALSE                                                \* no revoke was given up on
  /\ live = FALSE                                                   \* the edge reads its copy
  /\ stale = FALSE                                                 \* no edge check used old grants
  /\ checked = [r \in Requesters |-> "idle"]                         \* no attempt running
  /\ revoked = 0                                                     \* nothing revoked yet
  /\ bad = FALSE                                                     \* nothing committed wrongly
  /\ wrong = FALSE                                                   \* nothing refused wrongly

\* Requester r's attempt, reaching the core as s, reads its permissions: a
\* pre-checked one on the snapshot first (as r itself: the wildcard for no
\* identity), then in the database's transaction in the code's order. The
\* first refusal is the one r hears.
Check(r, s) ==
  /\ checked[r] = "idle"                                             \* r has no attempt running
  /\ LET edge == IF s = "prechecked"                                 \* only the runner pre-checks
                   THEN FirstMissingIn(EdgeView, r, EdgeOrder)       \* what the snapshot finds missing
                   ELSE "none"                                       \* a direct write: nothing checked here
         missing == IF edge # "none"                                 \* the edge refused first
                      THEN edge                                      \* so that is the refusal
                      ELSE FirstMissing(Acting(r), Order)            \* else what the database finds missing
     IN
       /\ checked' = [checked EXCEPT ![r] = IF missing = "none" THEN "ok" ELSE missing]  \* remember the decision
       /\ wrong' = (wrong \/ (missing # "none" /\ missing # FirstMissing(r, GoOrder)))  \* a refusal must name Go's first
       /\ stale' = (stale \/ (s = "prechecked" /\ (acked \/ dropped)  \* after the revoke returned or was dropped,
                      /\ edge # FirstMissing(r, EdgeOrder)))         \* the edge must decide on the new grants
  /\ UNCHANGED <<grants, snap, acked, dropped, live, revoked, bad>>

\* Requester r's attempt commits. The reads were in the transaction, so a
\* revoke since the check aborts the commit and the attempt checks again
\* (back to "idle"). RED OutsideTxn read them outside: the old decision stands.
Commit(r) ==
  /\ checked[r] = "ok"                                               \* only an allowed attempt commits
  /\ IF Bug # "OutsideTxn" /\ FirstMissing(Acting(r), Order) # "none"
       THEN /\ checked' = [checked EXCEPT ![r] = "idle"]             \* validation fails: run again
            /\ UNCHANGED bad                                         \* nothing written
       ELSE /\ checked' = [checked EXCEPT ![r] = "idle"]             \* the write lands; r may ask again
            /\ bad' = (bad \/ FirstMissing(r, GoOrder) # "none")    \* landing without Go's permissions is the bug
  /\ UNCHANGED <<grants, snap, acked, dropped, live, stale, revoked, wrong>>

\* A refused attempt ends; its caller may ask again.
Refused(r) ==
  /\ checked[r] \in {Get, Own}                                       \* r was refused
  /\ checked' = [checked EXCEPT ![r] = "idle"]                       \* the attempt is over
  /\ UNCHANGED <<grants, snap, acked, dropped, live, stale, revoked, bad, wrong>>

\* The node owner revokes permission p from requester r, once: the revoke
\* commits to storage. The edge's copy is not swapped yet. RED StaleEdge
\* returns the revoke right here, before the swap.
Revoke(r, p) ==
  /\ revoked = 0                                                     \* one revoke keeps the model small
  /\ p \in grants[r]                                                 \* r holds p
  /\ grants' = [grants EXCEPT ![r] = @ \ {p}]                        \* p is gone
  /\ revoked' = 1                                                    \* count it
  /\ acked' = (Bug = "StaleEdge")                                   \* RED: the revoke returns at once
  /\ UNCHANGED <<snap, dropped, live, stale, checked, bad, wrong>>

\* After a committed write, the node copies the grants into a new snapshot
\* and swaps it in; only then does the revoke return (refresh_edge runs
\* before in_write returns, or as a commit callback the commit awaits). A
\* revoke that was dropped never gets here: its refresh was dropped with it.
Swap ==
  /\ ~dropped                                                        \* the revoke is still running
  /\ snap # grants                                                  \* the copy is behind storage
  /\ snap' = grants                                                  \* the fresh copy goes in whole
  /\ acked' = TRUE                                                   \* and the revoke returns
  /\ UNCHANGED <<grants, dropped, live, stale, checked, revoked, bad, wrong>>

\* Whoever asked for the revoke gives up on it after its commit, before the
\* swap (its future is dropped). The write's RefreshGuard withdraws the copy as
\* it drops, so the edge reads storage. RED NoWithdraw has no guard: the old
\* copy stays in place, and nothing is left to swap it.
Drop ==
  /\ revoked = 1                                                     \* the revoke has committed
  /\ ~acked /\ ~dropped                                              \* and has neither returned nor been dropped
  /\ snap # grants                                                  \* its swap has not run
  /\ dropped' = TRUE                                                 \* the caller gave up on it
  /\ live' = (Bug # "NoWithdraw")                                    \* the guard withdraws the copy
  /\ UNCHANGED <<grants, snap, acked, stale, checked, revoked, bad, wrong>>

Next ==
  \/ \E r \in Requesters, s \in Surfaces : Check(r, s)               \* a request arrives and is checked
  \/ \E r \in Requesters : Commit(r) \/ Refused(r)                   \* a request's later steps
  \/ \E r \in Requesters, p \in {Get, Own} : Revoke(r, p)            \* a concurrent revoke
  \/ Swap                                                            \* the edge's copy catches up
  \/ Drop                                                            \* the revoke's caller gives up on it

Spec == Init /\ [][Next]_vars

\* Promise 1: no write commits for a caller that lacks a permission Go checks.
INV_NoEffectWithoutPermission == ~bad

\* Promise 2: every refusal names the first permission, in Go's order, the caller lacks.
INV_RefusalNamesGoFirst == ~wrong

\* Promise 3: once a revoke has returned, or its caller has dropped it, every
\* edge check uses the new grants.
INV_EdgeSeesReturnedRevoke == ~stale
====
