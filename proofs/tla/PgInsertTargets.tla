-------------------------- MODULE PgInsertTargets --------------------------
\* A client supplies one or two rows, with or without conflict handling.
\* A repeated target must never reach the executor on any of those paths.
\* Models validate_insert_targets in crates/database/pg-compat/src/bridge/dml.rs.
EXTENDS Naturals, Sequences  \* Count positions in the list of column names.
\* A red run omits the check on one of the routes.
CONSTANT Bypass
\* Pick the target list and route, then scan one column at a time.
VARIABLES names, route, pos, seen, outcome
\* Three positions include non-adjacent repeats and a fully distinct list.
Init ==  \* Start a statement before reading its first target.
    /\ names \in [1..3 -> {"a", "b", "c"}]  \* Try every three-name list.
    \* These routes all share a target list, whatever the values.
    /\ route \in {"single", "batch", "conflict"}
    \* No target has been read and no row has been sent.
    /\ pos = 1 /\ seen = {} /\ outcome = "reading"
\* Scan before dispatch, then leave the terminal decision unchanged.
Next ==  \* One step checks at most one new target.
    /\ UNCHANGED <<names, route>>  \* We cannot change the client's statement.
    /\ IF outcome # "reading" THEN UNCHANGED <<pos, seen, outcome>>  \* The decision is final.
       ELSE IF pos > Len(names)  \* Have we checked the last name?
            \* Only a fully checked statement may write.
            THEN /\ outcome' = "execute" /\ UNCHANGED <<pos, seen>>
            ELSE IF names[pos] \in seen /\ route # Bypass  \* Does this route catch the repeat?
                 \* Stop on the first repeated name, before any row runs.
                 THEN /\ outcome' = "42701" /\ UNCHANGED <<pos, seen>>
                 \* Remember the new target and advance to the next one.
                 ELSE /\ seen' = seen \cup {names[pos]} /\ pos' = pos + 1
                      /\ UNCHANGED outcome  \* The scan is not finished yet.
\* Successful dispatch is equivalent to every pair of positions naming different fields.
INV_Targets == outcome = "reading" \/ ((outcome = "execute") =  \* Check both possible final decisions.
    (\A i,j \in DOMAIN names : i # j => names[i] # names[j]))  \* Distinct positions need distinct names.
=============================================================================
