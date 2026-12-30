--------------------------- MODULE PgNamedParse ---------------------------
\* A PostgreSQL driver parses a replacement while a statement may still have a name.
\* A duplicate named Parse must never succeed or change the value returned after Sync.
\* A closed name or the unnamed slot must never be prevented from accepting a replacement.
\* Rust: crates/database/pg-compat/src/wire/process.rs dispatch
EXTENDS Naturals                                                   \* Use two distinguishable query results.
CONSTANT Fault                                                     \* Each red run changes one decision.
VARIABLES phase, named, occupied, reply, stored, value              \* Track a Parse, a Sync and the value executed afterward.
vars == <<phase, named, occupied, reply, stored, value>>             \* Record the state and its visible result together.
Init == /\ phase = "start"                                         \* The second Parse is about to arrive.
        /\ named \in BOOLEAN /\ occupied \in BOOLEAN                 \* A prior Close may have released the name.
        /\ stored = IF occupied THEN 10 ELSE 0                     \* An existing statement returns ten.
        /\ reply = "none" /\ value = 0                              \* No reply or row yet.
Conflict == named /\ occupied                                      \* Only a live named slot blocks replacement.
Refuse == (Conflict /\ Fault # "allow") \/                          \* A duplicate should report an error.
          (~named /\ Fault = "unnamed") \/                          \* An unnamed slot can be overwritten.
          (named /\ ~occupied /\ Fault = "closed")                  \* A released name can be assigned again.
Next == /\ UNCHANGED <<named, occupied>>                            \* Remember the state just before Parse.
        /\ \/ /\ phase = "start" /\ phase' = "sync"                 \* Decide on Parse before updating the store.
              /\ reply' = IF Refuse THEN "42P05" ELSE "complete"    \* Distinguish error from completion.
              /\ stored' = IF Refuse /\ Fault # "replace" THEN stored ELSE 20 \* A refused Parse cannot install its SQL.
              /\ UNCHANGED value                                   \* Executing is a later step.
           \/ /\ phase = "sync" /\ phase' = "done"                  \* Synchronize, bind and execute the surviving statement.
              /\ UNCHANGED <<reply, stored>>                        \* Sync does not replace a statement.
              /\ value' = stored                                   \* Observe the query that actually ran.
\* Check the Parse reply and the later row, so an error alone cannot hide replacement.
INV_StoredStatement == phase = "done" =>                           \* Observe both steps together.
    <<reply, value>> = IF Conflict THEN <<"42P05", 10>> ELSE <<"complete", 20>> \* Only duplicates keep the old value.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
