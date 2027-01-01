------------------------- MODULE OlderWriteParts -------------------------
\* A writer changes Andy's name through a schema that may not expose email.
\* A partial write must keep the hidden email, its clear or its absence intact,
\* even after the database reopens. An explicit clear or full replacement
\* must not resurrect the old value.
\* Rust: crates/database/db/src/collection/value.rs prepare_document_value, merge_local_document_value
\* Rust: crates/database/db/src/collection/index.rs update_with_indexes_parts
EXTENDS Naturals                                              \* Numbers identify fields and order their updates.
CONSTANT Mode                                                 \* A negative control breaks one write or reload rule.
VARIABLES route, prior, phase, email, name, readback             \* Track the writer, original part, stored document and reopened view.
vars == <<route,prior,phase,email,name,readback>>               \* A pause must leave the whole document and observation unchanged.
Absent == [id |-> 0, height |-> 0, state |-> "absent"]         \* No email part was stored.
Live == [id |-> 4, height |-> 1, state |-> "a@example.org"]    \* The original writer supplied an email address.
Cleared == [id |-> 4, height |-> 2, state |-> "clear"]         \* A later clear retains its field identity and a newer height.
Hidden == route \in {"activate", "pin"}                         \* earlier schema omits email
Init == /\ route \in {"activate", "pin", "same", "replace", "clear"} \* Try an activated or pinned older schema and three visible-write controls.
        /\ prior \in {Live,Cleared,Absent}                      \* A stored clear must remain distinct from absence.
        /\ phase="read" /\ name="Andy" /\ email=prior /\ readback=Absent \* The writer starts from the prior document before any reopen.
Built == CASE route="same" -> email                            \* same-version operand
           [] route="clear" -> Cleared                         \* declared field, explicit clear
           [] OTHER -> Absent                                  \* structural put by older schema
HiddenResult == CASE Mode="Drop" \/ (Mode="Pin" /\ route="pin") -> Built \* Lose hidden parts on every old-schema patch or just a pinned patch.
            [] Mode="Reseed" /\ email=Cleared -> Live          \* Bring back a cleared address.
            [] Mode="Forget" /\ email=Cleared -> Absent        \* Discard the evidence of a clear.
            [] Mode="Invent" /\ email=Absent -> Live           \* Add an address that was never present.
            [] Mode="Rekey" /\ email=Live -> [email EXCEPT !.id = 8] \* Preserve the text under a different field identity.
            [] Mode="Reset" /\ email=Cleared -> [email EXCEPT !.height = 1] \* Roll back the clear's ordering information.
            [] OTHER -> email                                  \* The correct patch carries the entire hidden part.
Result == CASE Mode="Replace" /\ route="replace" -> email      \* Incorrectly inherit an omitted field on replacement.
            [] Mode="Override" /\ route="clear" -> email       \* Restore an old part over an explicit clear.
            [] Mode="Operand" /\ route="same" -> Absent        \* Lose the same-schema operand.
            [] OTHER -> IF Hidden THEN HiddenResult ELSE Built \* Respect the writing schema's authority over visible fields.
Write == /\ phase="read" /\ phase'="committed" /\ name'="Andrew" \* Commit the requested name change.
         /\ email'=Result /\ UNCHANGED <<prior,route,readback>> \* Store the chosen part without changing the evidence used for comparison.
Reopen == /\ phase="committed" /\ phase'="done"                \* Inspect the committed document after reopening.
          /\ readback'=(IF Mode="Reload" /\ Hidden THEN Absent ELSE email) \* The reload fault hides a part that survived the commit.
          /\ UNCHANGED <<prior,route,name,email>>              \* Reading must not rewrite the stored document.
Next == Write \/ Reopen                                        \* Commit and then observe the result.
Expected == IF route="replace" THEN Absent ELSE IF route="clear" THEN Cleared ELSE prior \* Only replacement or a requested clear changes email.
INV_Parts == /\ (phase#"read" => name="Andrew" /\ email=Expected) \* Check both the edit and the complete stored email part.
             /\ (phase="done" => readback=Expected)           \* The reopened view must agree with the intended document.
Spec == Init /\ [][Next]_vars                                  \* The writer and reader may pause between decisions.
================================================================================
