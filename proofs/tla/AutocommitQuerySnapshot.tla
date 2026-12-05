---- MODULE AutocommitQuerySnapshot ----
\* A reader opens a frozen picture, validates, plans, and scans it twice.
\* A writer may change the index and rows together at any point.
\* crates/database/db/src/txn/registry/lifecycle.rs DbTransactionRegistry::read_as opens the picture.
\* crates/engine/query/src/runner/turn.rs QueryRunner::lent passes it to planning and fetching.
\* crates/engine/query/src/runner/executor.rs QueryRunner::run_prepared sends the query to the read turn before validation.
\* crates/database/db/src/collection/provider.rs TxnCollectionProvider supplies the frozen catalog.

\* Integers give us a sentinel for a step that has not happened.
EXTENDS Integers
\* The switches let each red configuration break one connection to the picture.
CONSTANTS ValidateFromSnapshot, PlanFromSnapshot, FetchFromSnapshot
\* Each generation represents a complete committed index and row set.
VARIABLES live, snapshot, validation, plan, first, second
\* Put the whole state in one tuple so a step can leave it alone.
vars == <<live, snapshot, validation, plan, first, second>>
\* Nothing has read yet; zero is the first committed generation.
Init == /\ live = 0
        /\ snapshot = -1 /\ validation = -1 /\ plan = -1 /\ first = -1 /\ second = -1
\* The writer publishes its changes once, together.
Write == /\ live = 0 /\ live' = 1
         /\ UNCHANGED <<snapshot, validation, plan, first, second>>
\* Opening the transaction pins the currently committed generation.
Open == /\ snapshot = -1 /\ snapshot' = live
        /\ UNCHANGED <<live, validation, plan, first, second>>
\* A correct validation waits for the turn; a live validation runs before it.
Validate == /\ validation = -1
            /\ IF ValidateFromSnapshot THEN snapshot # -1 ELSE snapshot = -1
            /\ validation' = IF ValidateFromSnapshot THEN snapshot ELSE live
            /\ UNCHANGED <<live, snapshot, plan, first, second>>
\* Planning chooses indexes using the pinned catalog, not today's catalog.
Plan == /\ snapshot # -1 /\ validation # -1 /\ plan = -1
        /\ plan' = IF PlanFromSnapshot THEN snapshot ELSE live
        /\ UNCHANGED <<live, snapshot, validation, first, second>>
\* Either scan uses the same handle even when the writer has committed.
Fetch == IF FetchFromSnapshot THEN snapshot ELSE live
\* Start the first scan only once the plan exists.
First == /\ plan # -1 /\ first = -1 /\ first' = Fetch
         /\ UNCHANGED <<live, snapshot, validation, plan, second>>
\* The later scan is still part of the same request.
Second == /\ first # -1 /\ second = -1 /\ second' = Fetch
          /\ UNCHANGED <<live, snapshot, validation, plan, first>>
\* The reader and writer can take their steps in any enabled order.
Spec == Init /\ [][Write \/ Open \/ Validate \/ Plan \/ First \/ Second]_vars
\* Everything the request has read comes from its one picture.
INV_OneSnapshot == \A seen \in {plan, first, second}: seen = -1 \/ seen = snapshot
\* Once the turn opens, the earlier validation must agree with its catalog.
INV_ValidationSnapshot == snapshot = -1 \/ validation = -1 \/ validation = snapshot
====
