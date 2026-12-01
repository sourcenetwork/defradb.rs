---- MODULE CoreDispatch ----
\* The story, in plain words.
\*
\* Every edge (HTTP, the CLI through HTTP, FFI, the node and WASM) asks the
\* core for the same schema-evolution operations: patch a collection, set the
\* active version, set a migration, add a lens, list lenses, list
\* collections. Each request carries a context: who is asking, and maybe the
\* ID of a transaction the caller opened. The core is one function per
\* operation, and it decides three things in the same way for every edge.
\*
\*   - It checks the caller may do the operation (NAC) before it does anything.
\*   - A request that carries a transaction runs inside that transaction, so
\*     its writes stay private until the caller commits.
\*   - A request with no transaction runs on its own (autocommit) and its
\*     writes reach the shared store at once.
\*   - A failed patch or set-active statement rolls back and leaves earlier
\*     writes alone.
\*
\* What must never happen:
\*   1. A caller without the permission changes anything. (INV_NoEffectWithoutPermission)
\*   2. A request that names a transaction writes straight to the shared
\*      store, outside its transaction: the bug the HTTP patch handler had
\*      when it ignored the transaction header. (INV_TxnNeverAutocommits)
\*   3. A failed statement leaves writes behind. (INV_FailedStatementRollsBack)
\*
\* The Rust code this models:
\*   - NodeCore's patch_collection, set_active_collection_version,
\*     set_migration, add_lens, list_lenses,
\*     get_collections                            crates/entry-points/defra-node/src/node_core/collection.rs
\*   - the one dispatch per operation              crates/database/db/src/txn/registry/lifecycle.rs
\*     get_collections_as, patch_collection_as, set_active_collection_version_as,
\*     set_migration_as, add_lens_as, list_lenses_as
\*   - the NAC checks                              crates/database/db/src/definition/patch/mod.rs,
\*     crates/database/db/src/collection/ops/version.rs, crates/database/db/src/collection/ops/select.rs,
\*     crates/database/db/src/definition/migration/{set,lenses}.rs, crates/database/db/src/txn/registry/lenses.rs
\*   - the edges that call it                      crates/entry-points/defra-node/src/node_core/collection.rs,
\*     crates/surfaces/http/src/handlers/{collections,lens}.rs, crates/entry-points/ffi/src/lens.rs,
\*     crates/entry-points/ffi/src/collection/{patch,select,set_active}.rs,
\*     crates/surfaces/wasm/src/client/collection_ops.rs
EXTENDS Naturals, FiniteSets

CONSTANTS
  Callers,   \* who can send requests
  Allowed,   \* the callers NAC lets do these operations
  Txns,      \* transaction IDs a request may carry
  Bug        \* "None" for the real code; otherwise the guard a RED config removes

\* A request carries no transaction when its txn is NoTxn.
NoTxn == "none"
\* The operations with statement savepoints, and every other write as one.
Ops == {"patch", "setActive", "other"}

VARIABLES
  store,     \* the writes that reached the shared store: <<caller, op>> pairs
  private,   \* per transaction, the writes it holds until commit
  sent,      \* how many requests have been sent, to keep the model finite
  leaked,    \* TRUE once a request that named a transaction wrote the store
  keptFailed \* TRUE once a failed statement leaves writes behind

vars == <<store, private, sent, leaked, keptFailed>>

TypeOK ==
  /\ store \subseteq (Callers \X Ops)                     \* the store holds caller-op pairs
  /\ private \in [Txns -> SUBSET (Callers \X Ops)]        \* each transaction holds caller-op pairs
  /\ sent \in 0..3                                         \* at most three requests
  /\ leaked \in BOOLEAN                                    \* the leak flag is a truth value
  /\ keptFailed \in BOOLEAN                                \* the failed-write flag is a truth value

Init ==
  /\ store = {}                                            \* nothing written yet
  /\ private = [t \in Txns |-> {}]                         \* every transaction is empty
  /\ sent = 0                                              \* no request sent
  /\ keptFailed = FALSE                                    \* no failed writes kept
  /\ leaked = FALSE                                        \* nothing leaked

\* Whether the core lets caller c through. RED NoNac skips the check.
Permitted(c) == Bug = "NoNac" \/ c \in Allowed

\* Caller c sends operation op, carrying transaction t (or NoTxn).
Request(c, op, t, fails) ==
  /\ sent < 3                                              \* keep the run finite
  /\ sent' = sent + 1                                      \* count it
  /\ IF ~Permitted(c)
       THEN UNCHANGED <<store, private, leaked, keptFailed>>           \* refused: nothing changes
     ELSE IF t = NoTxn \/ Bug = "IgnoreTxn"
       \* No transaction (or, under RED IgnoreTxn, a transaction the edge
       \* dropped): the operation commits on its own.
       THEN /\ store' = store \cup {<<c, op>>}
            /\ leaked' = (leaked \/ t # NoTxn)                \* a named transaction was bypassed
            /\ UNCHANGED <<private, keptFailed>>
     ELSE IF fails /\ (Bug = "None" \/ (Bug = "KeepFailedSetActive" /\ op # "setActive"))
       THEN UNCHANGED <<store, private, leaked, keptFailed>>           \* roll back the failed statement
     ELSE /\ private' = [private EXCEPT ![t] = @ \cup {<<c, op>>}]  \* held by its transaction
          /\ keptFailed' = (keptFailed \/ fails)           \* remember a failed write that escaped rollback
          /\ UNCHANGED <<store, leaked>>

\* Failed patch and set-active statements run in explicit transactions.
Next == \E c \in Callers, op \in Ops, t \in Txns \cup {NoTxn}, fails \in BOOLEAN :
  /\ (fails => op \in {"patch", "setActive"} /\ t # NoTxn)
  /\ Request(c, op, t, fails)

Spec == Init /\ [][Next]_vars

\* INV_NoEffectWithoutPermission: nothing a refused caller sent is anywhere.
INV_NoEffectWithoutPermission ==
  /\ \A w \in store : w[1] \in Allowed                     \* the store holds only allowed callers' writes
  /\ \A t \in Txns : \A w \in private[t] : w[1] \in Allowed \* and so does every transaction

\* INV_TxnNeverAutocommits: a request that named a transaction never wrote
\* the shared store directly.
INV_TxnNeverAutocommits == ~leaked

\* A failed statement leaves none of its writes in the enclosing transaction.
INV_FailedStatementRollsBack == ~keptFailed
====
