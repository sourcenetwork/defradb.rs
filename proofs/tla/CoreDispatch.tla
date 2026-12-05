---- MODULE CoreDispatch ----
\* The story, in plain words.
\*
\* Every edge (HTTP, the CLI through HTTP, FFI, the node and WASM) asks the
\* core for the same schema-evolution operations: add a collection, patch a
\* collection, set the active version, set a migration, add a lens, list
\* lenses, list collections. Each request carries a context: who is asking,
\* and maybe the ID of a transaction the caller opened. The core is one
\* function per operation, and it decides three things in the same way for
\* every edge.
\*
\*   - It checks the caller may do the operation (NAC) before it does anything.
\*   - A request that carries a transaction runs inside that transaction, so
\*     its writes stay private until the caller commits. For a definition
\*     change (add, patch, set active, set migration, delete), its NAC check
\*     reads the grants inside that transaction too: the grants as they were
\*     when the transaction began, plus a read the commit validates. Adding
\*     and listing lenses and listing collections check the committed grants
\*     even in a transaction; the requests this model sends are definition
\*     changes, so it says nothing about those three.
\*   - A request with no transaction runs on its own (autocommit) and its
\*     writes reach the shared store at once, decided on the grants as they
\*     are then.
\*   - A patch is no exception: inside a transaction it is held by that
\*     transaction like every other operation (PatchInTxn models the rest).
\*   - A failed patch or set-active statement rolls back and leaves earlier
\*     writes alone.
\*
\* The node owner may revoke a caller's grant at any time; the revoke commits
\* on its own. A transaction that read a grant a revoke has since changed
\* fails its commit as a conflict, and none of its writes land.
\*
\* The HTTP edge may check NAC before the core does, on the committed grants.
\* For a request that names a transaction it must leave a definition
\* operation's check to the core: the committed grants are not the ones the
\* transaction sees, so the edge would refuse what the transaction allows,
\* and the operation would not behave as it does in-process.
\*
\* What must never happen:
\*   1. A write lands for a caller that lacks the permission when it lands,
\*      or enters a transaction whose grants refuse its caller.
\*      (INV_NoEffectWithoutPermission)
\*   2. A request that names a transaction writes straight to the shared
\*      store, outside its transaction: the bug the HTTP patch handler had
\*      when it ignored the transaction header. (INV_TxnNeverAutocommits)
\*   3. A request in a transaction is refused although the transaction's
\*      grants allow its caller: the bug the HTTP edge had when it checked
\*      the committed grants for a patch that named a transaction.
\*      (INV_TxnDecidesAtItsSnapshot)
\*   4. A failed statement leaves writes behind. (INV_FailedStatementRollsBack)
\*   5. A failed statement whose undo also failed reaches the store: its
\*      transaction must refuse every later request and its commit, so only
\*      a discard ends it. (INV_StuckNeverCommits)
\*
\* The Rust code this models:
\*   - NodeCore's patch_collection, set_active_collection_version,
\*     set_migration, add_lens, list_lenses,
\*     get_collections                            crates/entry-points/defra-node/src/node_core/collection.rs
\*   - the one dispatch per operation              crates/database/db/src/txn/registry/lifecycle.rs
\*     add_collection_as, get_collections_as, patch_collection_as,
\*     set_active_collection_version_as, set_migration_as, add_lens_as, list_lenses_as
\*   - the NAC checks                              crates/database/db/src/definition/patch/mod.rs,
\*     crates/database/db/src/collection/ops/version.rs, crates/database/db/src/collection/ops/select.rs,
\*     crates/database/db/src/definition/migration/{set,lenses}.rs, crates/database/db/src/txn/registry/lenses.rs
\*   - the checks in the transaction               crates/database/db/src/access/nac.rs DB::check_node_access_in_txn,
\*     called by crates/database/db/src/txn/registry/patches.rs patch_collection_in_txn_as,
\*     crates/database/db/src/txn/registry/schemas.rs add_collection, set_migration_in_txn_as,
\*     crates/database/db/src/txn/registry/collections.rs set_collection_active_in_txn_as,
\*     delete_collections_in_txn_as
\*   - the stuck transaction                       crates/database/db/src/txn/registry/owned.rs
\*     OwnedTxn::after_request, usable, lend, alone, commit, commit_confirmed
\*   - the edge leaving them to the core           crates/surfaces/http/src/auth_middleware.rs auth_middleware,
\*     crates/surfaces/http/src/route_table.rs row_txn, crates/surfaces/http/src/route_permissions.rs decided_in_txn
\*   - the edges that call it                      crates/entry-points/defra-node/src/node_core/collection.rs,
\*     crates/surfaces/http/src/handlers/{collections,lens,schema}.rs, crates/entry-points/ffi/src/{lens,schema}.rs,
\*     crates/entry-points/ffi/src/collection/{patch,select,set_active}.rs,
\*     crates/surfaces/wasm/src/client/collection_ops.rs
EXTENDS Naturals, FiniteSets

CONSTANTS
  Callers,   \* who can send requests
  Allowed,   \* the callers NAC lets do these operations at the start
  Txns,      \* transaction IDs a request may carry, each begun at the start
  Bug        \* "None" for the real code; otherwise the guard a RED config removes

\* A request carries no transaction when its txn is NoTxn.
NoTxn == "none"
\* The definition changes with statement savepoints, and every other
\* definition change (add, set migration, delete) as one.
Ops == {"patch", "setActive", "other"}

\* RED NoNac: the core skips the check. RED IgnoreTxn: the edge drops the
\* transaction from the context. RED EdgeOutsideTxn: the HTTP edge checks the
\* committed grants for a request that names a transaction. RED CommittedRead:
\* the core checks a transaction's request on the committed grants, outside
\* the transaction, so its commit validates nothing. RED KeepFailed: a failed
\* statement is not rolled back. RED KeepFailedSetActive: a failed set-active
\* statement is not. RED CommitStuck: a transaction whose failed statement
\* could not be undone still commits.
ASSUME Bug \in {"None", "NoNac", "IgnoreTxn", "EdgeOutsideTxn", "CommittedRead",
                "KeepFailed", "KeepFailedSetActive", "CommitStuck"}

VARIABLES
  allowed,     \* the committed grants: who may do these operations now
  snap,        \* per transaction, the grants as it sees them
  reads,       \* per transaction, the callers whose grant it read
  store,       \* the writes that reached the shared store: <<caller, op>> pairs
  private,     \* per transaction, the writes it holds until commit
  done,        \* the transactions that committed or failed their commit
  sent,        \* how many requests have been sent, to keep the model finite
  leaked,      \* TRUE once a request that named a transaction wrote the store
  unpermitted, \* TRUE once a write landed for a caller the grants refused
  overRefused, \* TRUE once a transaction's request was refused its grants allow
  keptFailed,  \* TRUE once a failed statement leaves writes behind
  stuck,       \* the transactions holding a failed statement whose undo failed
  landedStuck  \* TRUE once a stuck transaction's writes reached the store

vars == <<allowed, snap, reads, store, private, done, sent, leaked, unpermitted, overRefused,
          keptFailed, stuck, landedStuck>>

TypeOK ==
  /\ allowed \subseteq Callers                             \* the grants name callers
  /\ snap \in [Txns -> SUBSET Callers]                     \* so does each transaction's view
  /\ reads \in [Txns -> SUBSET Callers]                    \* each transaction read callers' grants
  /\ store \subseteq (Callers \X Ops)                      \* the store holds caller-op pairs
  /\ private \in [Txns -> SUBSET (Callers \X Ops)]         \* each transaction holds caller-op pairs
  /\ done \subseteq Txns                                   \* the finished transactions
  /\ sent \in 0..3                                         \* at most three requests
  /\ leaked \in BOOLEAN                                    \* the flags are truth values
  /\ unpermitted \in BOOLEAN
  /\ overRefused \in BOOLEAN
  /\ keptFailed \in BOOLEAN
  /\ stuck \subseteq Txns                                  \* the stuck transactions
  /\ landedStuck \in BOOLEAN

Init ==
  /\ allowed = Allowed                                     \* the starting grants
  /\ snap = [t \in Txns |-> Allowed]                       \* every transaction begins on them
  /\ reads = [t \in Txns |-> {}]                           \* nothing read yet
  /\ store = {}                                            \* nothing written yet
  /\ private = [t \in Txns |-> {}]                         \* every transaction is empty
  /\ done = {}                                             \* none finished
  /\ sent = 0                                              \* no request sent
  /\ leaked = FALSE                                        \* nothing leaked
  /\ unpermitted = FALSE                                   \* nothing landed unpermitted
  /\ overRefused = FALSE                                   \* nothing refused wrongly
  /\ keptFailed = FALSE                                    \* no failed writes kept
  /\ stuck = {}                                            \* no transaction stuck
  /\ landedStuck = FALSE                                   \* nothing stuck landed

\* Whether the core lets caller c through in transaction t (or NoTxn).
CoreGrants(c, t) ==
  \/ Bug = "NoNac"
  \/ IF t = NoTxn \/ Bug \in {"IgnoreTxn", "CommittedRead"} THEN c \in allowed ELSE c \in snap[t]

\* Whether the edge refuses caller c's request carrying t before the core.
EdgeRefuses(c, t) == t # NoTxn /\ Bug = "EdgeOutsideTxn" /\ c \notin allowed

\* The owner revokes caller c's grant; the revoke commits on its own.
Revoke(c) ==
  /\ c \in allowed
  /\ allowed' = allowed \ {c}
  /\ UNCHANGED <<snap, reads, store, private, done, sent, leaked, unpermitted, overRefused,
                 keptFailed, stuck, landedStuck>>

\* Caller c sends operation op, carrying transaction t (or NoTxn). A failing
\* statement's undo itself may fail (undoFails).
Request(c, op, t, fails, undoFails) ==
  /\ sent < 3                                              \* keep the run finite
  /\ t = NoTxn \/ t \notin done                            \* a finished transaction takes nothing
  /\ t = NoTxn \/ t \notin stuck                           \* a stuck transaction takes nothing
  /\ sent' = sent + 1                                      \* count it
  /\ UNCHANGED <<allowed, snap, done, landedStuck>>
  /\ IF t # NoTxn /\ Bug # "IgnoreTxn" /\ Bug # "CommittedRead"
       THEN reads' = [reads EXCEPT ![t] = @ \cup {c}]      \* the check read c's grant in t
       ELSE UNCHANGED reads
  /\ IF EdgeRefuses(c, t) \/ ~CoreGrants(c, t)
       \* Refused: nothing changes, and a transaction that grants c says the
       \* refusal was not its own.
       THEN /\ overRefused' = (overRefused \/ (t # NoTxn /\ c \in snap[t]))
            /\ UNCHANGED <<store, private, leaked, unpermitted, keptFailed, stuck>>
     ELSE IF t = NoTxn \/ Bug = "IgnoreTxn"
       \* No transaction (or, under RED IgnoreTxn, a transaction the edge
       \* dropped): the operation commits on its own.
       THEN /\ store' = store \cup {<<c, op>>}
            /\ leaked' = (leaked \/ t # NoTxn)              \* a named transaction was bypassed
            /\ unpermitted' = (unpermitted \/ c \notin allowed)
            /\ UNCHANGED <<private, overRefused, keptFailed, stuck>>
     ELSE IF fails /\ undoFails
       \* The undo failed: the writes stay, but the transaction is stuck, so
       \* only a discard ends it.
       THEN /\ private' = [private EXCEPT ![t] = @ \cup {<<c, op>>}]
            /\ stuck' = stuck \cup {t}
            /\ unpermitted' = (unpermitted \/ c \notin snap[t])
            /\ UNCHANGED <<store, leaked, overRefused, keptFailed>>
     ELSE IF fails /\ (Bug \notin {"KeepFailed", "KeepFailedSetActive"}
                       \/ (Bug = "KeepFailedSetActive" /\ op # "setActive"))
       \* The failed statement rolls back to its savepoint.
       THEN UNCHANGED <<store, private, leaked, unpermitted, overRefused, keptFailed, stuck>>
     ELSE /\ private' = [private EXCEPT ![t] = @ \cup {<<c, op>>}]  \* held by its transaction
          /\ unpermitted' = (unpermitted \/ c \notin snap[t])
          /\ keptFailed' = (keptFailed \/ fails)           \* a failed write escaped rollback
          /\ UNCHANGED <<store, leaked, overRefused, stuck>>

\* Transaction t commits: a grant it read that a revoke has since changed
\* fails it as a conflict, and nothing it holds lands. A stuck transaction's
\* commit is refused too (RED CommitStuck lets it through).
Commit(t) ==
  /\ t \notin done
  /\ done' = done \cup {t}
  /\ private' = [private EXCEPT ![t] = {}]
  /\ IF (\E c \in reads[t] : (c \in snap[t]) # (c \in allowed))
        \/ (t \in stuck /\ Bug # "CommitStuck")
       THEN UNCHANGED <<store, unpermitted, landedStuck>>
       ELSE /\ store' = store \cup private[t]
            /\ unpermitted' = (unpermitted \/ \E w \in private[t] : w[1] \notin allowed)
            /\ landedStuck' = (landedStuck \/ t \in stuck)  \* a stuck statement's writes landed
  /\ UNCHANGED <<allowed, snap, reads, sent, leaked, overRefused, keptFailed, stuck>>

Next ==
  \/ \E c \in Callers : Revoke(c)
  \* Failed patch and set-active statements run in explicit transactions.
  \/ \E c \in Callers, op \in Ops, t \in Txns \cup {NoTxn}, fails, undoFails \in BOOLEAN :
       /\ (fails => op \in {"patch", "setActive"} /\ t # NoTxn)
       /\ (undoFails => fails)
       /\ Request(c, op, t, fails, undoFails)
  \/ \E t \in Txns : Commit(t)

Spec == Init /\ [][Next]_vars

\* INV_NoEffectWithoutPermission: no write landed, or entered a transaction,
\* for a caller the grants it was decided on refuse.
INV_NoEffectWithoutPermission == ~unpermitted

\* INV_TxnNeverAutocommits: a request that named a transaction never wrote
\* the shared store directly.
INV_TxnNeverAutocommits == ~leaked

\* INV_TxnDecidesAtItsSnapshot: a request in a transaction is refused only
\* when the transaction's own grants refuse its caller.
INV_TxnDecidesAtItsSnapshot == ~overRefused

\* A failed statement leaves none of its writes in the enclosing transaction.
INV_FailedStatementRollsBack == ~keptFailed

\* A failed statement that could not be undone never reaches the store: its
\* transaction can only be discarded.
INV_StuckNeverCommits == ~landedStuck
====
