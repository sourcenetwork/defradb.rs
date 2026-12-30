--------------------------- MODULE PgIndexName ---------------------------
\* Two migrations can try to register the same index name in the public catalog.
\* The first successful entry fixes both its table and its definition.
\* A replay may skip the entry or report a collision but must never replace it.
\* Rust: crates/database/pg-compat/src/handler/execute.rs
\* `execute_sql`, `register_index`
EXTENDS Naturals, Sequences                                           \* Count installed entries for one public name.
CONSTANT Fault                                                       \* Each red control changes a single policy.
VARIABLES phase, initial, proposed, skip, race, rows, answer             \* Observe the existing entry, concurrent install and command result.
vars == <<phase, initial, proposed, skip, race, rows, answer>>           \* Freeze the caller's proposal for the whole request.
original == <<"A", "code">>                                           \* The prior entry includes its definition, not just a table.
Init == /\ phase = "start"                                            \* No name has been checked yet.
        /\ initial \in BOOLEAN                                        \* A prior migration may have finished.
        /\ proposed \in {original, <<"A", "other">>, <<"B", "code">>}  \* Same, changed definition, or different owner.
        /\ skip \in BOOLEAN                                           \* Optional and ordinary forms have different success rules.
        /\ race \in BOOLEAN                                           \* Another migration may install the name between lookup and publication.
        /\ ~(initial /\ race)                                         \* Only an empty slot admits a competing first writer.
        /\ rows = IF initial THEN <<original>> ELSE <<>>                \* Read the original catalog slot.
        /\ answer = "pending"                                         \* The command has not completed.
Read == /\ phase = "start"                                            \* Observe one snapshot before attempting publication.
        /\ phase' = "seen"                                            \* A competitor may now win the slot.
        /\ rows' = IF race THEN <<original>> ELSE rows                 \* Treat the competing publication as an atomic step.
        /\ UNCHANGED <<initial, proposed, skip, race, answer>>          \* Only the catalog can change.
occupied == Len(rows) > 0 /\ ~(race /\ Fault = "stale")                \* A lost compare-and-swap must reread the slot.
            /\ ~(Fault = "table" /\ proposed[1] # original[1])         \* The name belongs to the whole public schema.
            /\ ~(Fault = "definition" /\ proposed # original)         \* A different column list does not create a new name.
Publish == /\ phase = "seen"                                          \* Use the current owner, not stale metadata.
           /\ phase' = "done"                                         \* Expose the resulting catalog and command status together.
           /\ rows' = IF occupied THEN IF Fault = "replace" THEN <<proposed>> ELSE rows  \* A collision cannot overwrite its owner.
                      ELSE IF Fault = "omit" /\ skip THEN rows ELSE Append(rows, proposed)  \* Install a new entry exactly once.
           /\ answer' = IF occupied /\ (~(skip \/ Fault = "ignore") \/ (skip /\ Fault = "refuse")) THEN "42P07" ELSE "ok"  \* Only a plain collision fails.
           /\ UNCHANGED <<initial, proposed, skip, race>>              \* The caller's request cannot change.
Next == Read \/ Publish                                               \* Either observe the slot or publish a decision.
\* An installed name has one original owner, and only conditional replays may succeed.
INV_Index == phase = "done" =>                                       \* Only inspect completed operations.
    /\ rows = IF initial \/ race THEN <<original>> ELSE <<proposed>>     \* New entries install, and established entries never change.
    /\ answer = IF (initial \/ race) /\ ~skip THEN "42P07" ELSE "ok"   \* The flag changes only collision reporting.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
