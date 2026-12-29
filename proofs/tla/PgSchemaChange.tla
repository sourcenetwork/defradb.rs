------------------------- MODULE PgSchemaChange -------------------------
\* A session changes the definitions of tables and indexes. A statement applies all
\* its operations or none. A transaction publishes its changes at COMMIT and loses
\* them at ROLLBACK. An index name is held once, across indexes and tables. A table
\* leaves no index and no row behind when it is dropped, and is not dropped while
\* another table has a relation to it, unless that table is dropped by the statement.
\* Rust: crates/database/pg-compat/src/handler/ddl.rs
\*       (DdlScope::finish, create_index_in, drop_tables_in, alter_table_in).
\* Other sessions are PgNameRace, the build of an index over rows is PgUniqueBuild;
\* permissions and the contents of rows are outside this model.
EXTENDS Naturals, Sequences
CONSTANT Mode                                   \* Each red run drops one guard.
Tables == {"T", "U"}                            \* The tables a statement may name.
Names == {"i", "T"}                             \* An index may be named like a table.
Ops == {[op |-> "createTable", t |-> "T"], [op |-> "createTable", t |-> "U"],
        [op |-> "createIndex", n |-> "i", t |-> "T"],
        [op |-> "createIndex", n |-> "T", t |-> "T"], [op |-> "dropIndex", n |-> "i"],
        [op |-> "dropTable", t |-> "T"], [op |-> "dropTable", t |-> "U"],
        [op |-> "dropBoth"], [op |-> "relate", t |-> "T", u |-> "U"],
        [op |-> "fill", t |-> "T"]}
Statements == UNION {[1..n -> Ops] : n \in 1..2} \* One statement or two of a script.
VARIABLES committed, work, pre, phase, lastOps, outcome, ended
vars == <<committed, work, pre, phase, lastOps, outcome, ended>>
Empty == [tables |-> {}, indexes |-> {}, rows |-> {}, refs |-> {}] \* Nothing defined.
Init == /\ committed = Empty /\ work = Empty /\ pre = Empty
        /\ phase = "idle"                       \* No transaction is open.
        /\ lastOps = <<>> /\ outcome = "none" /\ ended = "none"
Refused(s) == [ok |-> FALSE, s |-> s]           \* The operation fails and changes nothing.
Held(s, n) == n \in s.tables \/ \E x \in s.indexes : x[1] = n \* A table or index has the name.
Step(s, o) ==
  CASE o.op = "createTable" ->
         IF Held(s, o.t) THEN Refused(s)
         ELSE [ok |-> TRUE, s |-> [s EXCEPT !.tables = @ \cup {o.t}]]
    [] o.op = "createIndex" ->
         IF o.t \notin s.tables \/ (Mode # "NoNameCheck" /\ Held(s, o.n)) THEN Refused(s)
         ELSE [ok |-> TRUE, s |-> [s EXCEPT !.indexes = @ \cup {<<o.n, o.t>>}]]
    [] o.op = "dropIndex" ->
         IF ~(\E x \in s.indexes : x[1] = o.n) THEN Refused(s)
         ELSE [ok |-> TRUE, s |-> [s EXCEPT !.indexes = {x \in @ : x[1] # o.n}]]
    [] o.op = "dropTable" ->
         IF o.t \notin s.tables THEN Refused(s)
         ELSE IF Mode # "DropIgnoresDependents" /\ \E r \in s.refs : r[2] = o.t /\ r[1] # o.t
              THEN Refused(s)                  \* Another table has a relation to it.
         ELSE [ok |-> TRUE,
               s |-> [tables |-> s.tables \ {o.t},
                      indexes |-> IF Mode = "DropKeepsIndexes" THEN s.indexes
                                  ELSE {x \in s.indexes : x[2] # o.t}, \* Its indexes go with it.
                      rows |-> IF Mode = "DropKeepsRows" THEN s.rows
                               ELSE s.rows \ {o.t}, \* Its rows are purged first.
                      refs |-> {r \in s.refs : r[1] # o.t}]] \* Its own relations go with it.
    [] o.op = "dropBoth" ->                     \* DROP TABLE T, U: the relations between them are no dependents.
         IF ~({"T", "U"} \subseteq s.tables) THEN Refused(s)
         ELSE [ok |-> TRUE,
               s |-> [tables |-> {}, indexes |-> {}, rows |-> {}, refs |-> {}]]
    [] o.op = "relate" ->
         IF ~({o.t, o.u} \subseteq s.tables) THEN Refused(s)
         ELSE [ok |-> TRUE, s |-> [s EXCEPT !.refs = @ \cup {<<o.t, o.u>>}]]
    [] o.op = "fill" ->
         IF o.t \notin s.tables THEN Refused(s)
         ELSE [ok |-> TRUE, s |-> [s EXCEPT !.rows = @ \cup {o.t}]]
\* Apply the operations in order. The first refusal stops with what came before it.
RECURSIVE Run(_, _)
Run(s, ops) == IF ops = <<>> THEN [ok |-> TRUE, s |-> s]
               ELSE LET r == Step(s, Head(ops))
                    IN IF r.ok THEN Run(r.s, Tail(ops)) ELSE [ok |-> FALSE, s |-> s]
Auto == /\ phase = "idle"                       \* A statement outside a transaction.
        /\ \E ops \in Statements :
             LET res == Run(committed, ops)
             IN /\ committed' = IF res.ok \/ Mode = "PartialStatement" THEN res.s ELSE committed
                /\ outcome' = IF res.ok THEN "ok" ELSE "refused"
                /\ lastOps' = ops
        /\ pre' = committed /\ ended' = "none"
        /\ UNCHANGED <<work, phase>>
Begin == /\ phase = "idle"
         /\ phase' = "open" /\ work' = committed /\ pre' = committed
         /\ outcome' = "none" /\ ended' = "none"
         /\ UNCHANGED <<committed, lastOps>>
InTxn == /\ phase = "open"                      \* A statement of the open transaction.
         /\ \E ops \in Statements :
              LET res == Run(work, ops)
              IN /\ work' = IF res.ok \/ Mode = "PartialStatement" THEN res.s ELSE work
                 /\ phase' = IF res.ok THEN "open" ELSE "aborted" \* A refusal aborts it.
         /\ UNCHANGED <<committed, pre, lastOps, outcome, ended>>
Commit == /\ phase = "open"
          /\ committed' = work /\ phase' = "idle"
          /\ ended' = "committed" /\ outcome' = "none"
          /\ UNCHANGED <<work, pre, lastOps>>
Rollback == /\ phase \in {"open", "aborted"}
            /\ committed' = IF Mode = "LeakyRollback" THEN work ELSE committed
            /\ phase' = "idle" /\ ended' = "rolledback" /\ outcome' = "none"
            /\ UNCHANGED <<work, pre, lastOps>>
Next == Auto \/ Begin \/ InTxn \/ Commit \/ Rollback
Spec == Init /\ [][Next]_vars
Wellformed(s) == /\ \A x \in s.indexes : x[2] \in s.tables \* An index belongs to a table.
                 /\ \A r \in s.refs : r[1] \in s.tables /\ r[2] \in s.tables \* A relation joins tables.
                 /\ s.rows \subseteq s.tables    \* A row belongs to a table.
Distinct(s) == /\ \A x, y \in s.indexes : x[1] = y[1] => x = y \* An index name is held once,
               /\ \A x \in s.indexes : x[1] \notin s.tables     \* and no table has it.
\* The definitions are well formed, in the open transaction and out of it.
INV_NoOrphans == Wellformed(committed) /\ Wellformed(work)
INV_NamesDistinct == Distinct(committed) /\ Distinct(work)
\* A statement outside a transaction applies all its operations or none.
INV_Atomic == (phase = "idle" /\ ended = "none" /\ outcome # "none") =>
                IF outcome = "ok" THEN /\ Run(pre, lastOps).ok /\ committed = Run(pre, lastOps).s
                ELSE committed = pre
\* A rolled back transaction leaves the definitions it began with.
INV_Rollback == ended = "rolledback" => committed = pre
=====================================================================
