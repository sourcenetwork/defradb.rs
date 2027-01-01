--------------------------- MODULE PortalNames ---------------------------
\* A client binds a named and an unnamed portal to different queries in either order.
\* Even the literal name POSTGRESQL_DEFAULT_NAME must never select the unnamed slot.
\* A description, execution or close must not read or remove the other result. A named page
\* must remain resumable and occupy its own place in the paging budget.
\* A missing portal must be reported under the name the client actually sent.
\* Rust: crates/database/pg-compat/src/wire/process.rs
\* `portal_key`, `dispatch`, `run`
EXTENDS Naturals                                              \* Two query numbers distinguish the returned rows.
CONSTANT Fault                                                \* Break one operation per red run.
VARIABLES phase, named, first, close, slots, result             \* Follow two bindings and one close.
vars == <<phase, named, first, close, slots, result>>           \* Keep the bind order and chosen close visible.
Key(n) == IF n = "" THEN "marker" ELSE IF n = "marker" THEN "" ELSE n \* Only the library marker needs an escape.
Init == /\ phase = "start" /\ named \in {"marker", "plain"}  \* Compare the literal spelling and a normal name.
        /\ first \in BOOLEAN /\ close \in BOOLEAN             \* Either bind can run first and either can be closed.
        /\ slots = [n \in {"marker", "plain", ""} |-> 0]     \* No result is installed.
        /\ result = 0                                         \* No row has been returned.
Bind == /\ phase = "start" /\ phase' = "bound"               \* Each Bind must affect only its own slot.
        /\ LET k == IF Fault = "bind" THEN named ELSE Key(named) IN \* The library would confuse the literal spelling with its default.
              slots' = IF first THEN [slots EXCEPT ![k] = 1, ![Key("")] = 2] \* Install the unnamed portal second.
                       ELSE [slots EXCEPT ![Key("")] = 2, ![k] = 1] \* Install the named portal second.
        /\ UNCHANGED <<named, first, close, result>>           \* The client has not yet read a row.
Describe == /\ phase = "bound" /\ phase' = "described"       \* Ask for the named portal’s result shape.
            /\ result' = slots[IF Fault = "describe" THEN named ELSE Key(named)] \* A wrong key describes the other result.
            /\ UNCHANGED <<named, first, close, slots>>         \* Describing cannot change either binding.
Close == /\ phase = "described" /\ phase' = "closed"         \* Close one binding, leaving the other available.
         /\ LET k == IF close THEN Key(named) ELSE Key("") IN  \* The client chooses one wire name.
               slots' = [slots EXCEPT ![IF Fault = "close" THEN named ELSE k] = 0] \* Remove only that slot.
         /\ UNCHANGED <<named, first, close, result>>           \* No execution yet.
Missing == /\ phase = "closed" /\ phase' = "missing"          \* Look up the closed portal by its original spelling.
           /\ LET k == IF close THEN Key(named) ELSE Key("") IN \* pgwire reports the internal key of the absent portal.
                 result' = IF Fault = "diagnostic" /\ k = "marker" THEN k ELSE Key(k) \* Undo both sides of the name swap.
           /\ UNCHANGED <<named, first, close, slots>>         \* A failed lookup cannot change a binding.
Read == /\ phase = "closed" /\ phase' = "done"               \* Alternatively execute the surviving portal without first triggering recovery.
        /\ result' = slots[IF close THEN Key("") ELSE IF Fault = "execute" THEN named ELSE Key(named)] \* Read its own row.
        /\ UNCHANGED <<named, first, close, slots>>            \* Keep the selected name for comparison.
Next == Bind \/ Describe \/ Close \/ Missing \/ Read            \* Check the diagnostic and the surviving result on separate paths.
\* Both slots start independent, and closing either one leaves the other result intact.
INV_Names == /\ phase \in {"bound", "described"} => slots[Key(named)] = 1 /\ slots[Key("")] = 2 \* No Bind replaces its sibling.
             /\ phase = "described" => result = 1               \* The named description belongs to the named query.
             /\ phase = "closed" => slots[IF close THEN Key(named) ELSE Key("")] = 0 \* The selected slot is gone.
             /\ phase = "missing" => result = IF close THEN named ELSE "" \* The diagnostic identifies the closed wire name.
             /\ phase = "done" => result = IF close THEN 2 ELSE 1 \* The remaining portal still runs its own query.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
