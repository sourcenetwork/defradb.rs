--------------------------- MODULE PortalRebind ---------------------------
\* A client binds another statement to a portal name it already uses.
\* A duplicate named Bind must report 42P03, never replace the result or reset its saved count.
\* The client must not receive a second completion or run later work before Sync. Closing a name
\* must allow reuse, and the unnamed portal must still accept a replacement.
\* Rust: crates/database/pg-compat/src/wire/connection.rs
\* `check_bind`
EXTENDS Naturals                                            \* Count successful Bind responses.
CONSTANT Fault                                              \* Try one wrong decision at a time.
VARIABLES phase, kind, target, held, code, replies, ran       \* Keep the selected statement and its saved row count.
vars == <<phase, kind, target, held, code, replies, ran>>     \* Observe the binding before Sync clears it.
Init == /\ phase = "ready" /\ kind \in {"live", "closed", "unnamed"} \* Start after the first successful Bind.
        /\ target = IF kind = "closed" THEN 0 ELSE 1         \* A closed portal no longer points at the first query.
        /\ held = IF kind = "live" THEN 2 ELSE 0             \* Only a named portal can have a tally.
        /\ replies = 1 /\ code = "ok" /\ ran = FALSE         \* One completion and no execution yet.
Refuse == (kind = "live" /\ Fault # "accept") \/ Fault = kind \* A live name alone must be refused.
Bind == /\ phase = "ready" /\ phase' = "bound"              \* Try to bind the second query to the same name.
        /\ code' = IF Refuse THEN IF Fault = "code" THEN "26000" ELSE "42P03" ELSE "ok" \* Tell a duplicate from a missing statement.
        /\ target' = IF Refuse /\ Fault # "replace" THEN target ELSE 2 \* Do not switch queries on error.
        /\ held' = IF Fault = "reset" THEN 0 ELSE held       \* Keep the suspended count on refusal.
        /\ replies' = IF Refuse /\ Fault # "reply" THEN replies ELSE replies + 1 \* Only success earns a completion.
        /\ UNCHANGED <<kind, ran>>                           \* A Bind does not execute either statement.
Execute == /\ phase = "bound" /\ phase' = "done"            \* Try one more Execute before Sync.
           /\ ran' = (code = "ok" \/ Fault = "run")          \* A refusal skips all work until the recovery boundary.
           /\ UNCHANGED <<kind, target, held, code, replies>> \* Inspect the result before cleanup.
Next == Bind \/ Execute                                        \* Send the replacement and the next message in order.
\* A duplicate preserves the original query and tally without accepting any later work.
INV_Bind == phase = "done" =>                               \* Check before Sync erases the evidence.
    IF kind = "live" THEN <<target, held, code, replies, ran>> = <<1, 2, "42P03", 1, FALSE>> \* Keep the first query intact.
    ELSE <<target, held, code, replies, ran>> = <<2, 0, "ok", 2, TRUE>> \* A free name or unnamed slot runs the later query.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
