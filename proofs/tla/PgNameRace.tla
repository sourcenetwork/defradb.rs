------------------------- MODULE PgNameRace -------------------------
\* Two sessions each take a name for a table or index in a transaction of their own. A
\* session decides that a name is free by reading the definitions, and that read is validated
\* when the transaction commits: a definition that changed since it began makes the commit
\* fail as a conflict. Two sessions never both commit the same name.
\* Rust: crates/database/db/src/index/client.rs (DB::catalog_in, a validated scan);
\*       crates/database/pg-compat/src/handler/ddl.rs (relations, create_table_in, create_index_in).
\* What a name is for, and the rest of the definition, are outside this model.
EXTENDS Naturals
CONSTANT Mode                                   \* Each red run drops one guard.
Sessions == {"a", "b"}                          \* Two clients, each with one transaction at a time.
Names == {"n", "m"}                             \* The names a session may take.
VARIABLES committed, snap, work, phase          \* The stored names, and what each session holds.
vars == <<committed, snap, work, phase>>        \* All of the state, for the steps below.
Init == /\ committed = {}                       \* The pairs of a name and its holder.
        /\ snap = [s \in Sessions |-> {}]       \* What the session's transaction began from.
        /\ work = [s \in Sessions |-> {}]       \* What it sees: its snapshot and its own names.
        /\ phase = [s \in Sessions |-> "idle"]    \* No session has a transaction open.
Begin(s) == /\ phase[s] = "idle"                \* A session without a transaction starts one.
            /\ phase' = [phase EXCEPT ![s] = "open"] \* It is open until it commits.
            /\ snap' = [snap EXCEPT ![s] = committed] \* It remembers the names stored now.
            /\ work' = [work EXCEPT ![s] = committed] \* It sees them, and has added none.
            /\ UNCHANGED committed              \* Beginning stores nothing.
Held(w, n) == \E x \in w : x[1] = n             \* Some definition has the name.
Take(s, n) == /\ phase[s] = "open"              \* A statement of an open transaction takes n.
              /\ ~Held(work[s], n)              \* The name is free in what the session reads.
              /\ work' = [work EXCEPT ![s] = @ \cup {<<n, s>>}] \* The name is its own, in what it sees alone.
              /\ UNCHANGED <<committed, snap, phase>> \* No other session sees it yet.
\* The commit applies the session's own writes. It is refused when the definitions it read
\* have changed since it began, unless the validation is dropped.
Commit(s) == /\ phase[s] = "open"               \* An open transaction ends.
             /\ IF committed = snap[s] \/ Mode = "NoValidation"
                THEN committed' = committed \cup (work[s] \ snap[s]) \* Its own names are stored.
                ELSE committed' = committed     \* A conflict: nothing is written.
             /\ phase' = [phase EXCEPT ![s] = "idle"] \* Stored or refused, it is over.
             /\ UNCHANGED <<snap, work>>        \* The next Begin replaces both.
\* Any session does any of the three at any time.
Next == \E s \in Sessions : Begin(s) \/ (\E n \in Names : Take(s, n)) \/ Commit(s)
\* Every run starts from Init and takes such steps, or none.
Spec == Init /\ [][Next]_vars
\* A name is held by one definition at most.
INV_NamesDistinct == \A x, y \in committed : x[1] = y[1] => x = y
=====================================================================
