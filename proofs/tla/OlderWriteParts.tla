------------------------- MODULE OlderWriteParts -------------------------
\* Rust: crates/database/db/src/collection/value.rs prepare_document_value, merge_local_document_value
\* Rust: crates/database/db/src/collection/index.rs update_with_indexes_parts
EXTENDS Naturals
CONSTANT Mode
VARIABLES route, prior, phase, email, name, readback
vars == <<route,prior,phase,email,name,readback>>
Absent == [id |-> 0, height |-> 0, state |-> "absent"]
Live == [id |-> 4, height |-> 1, state |-> "a@example.org"]
Cleared == [id |-> 4, height |-> 2, state |-> "clear"]
Hidden == route \in {"activate", "pin"}                         \* earlier schema omits email
Init == /\ route \in {"activate", "pin", "same", "replace", "clear"}
        /\ prior \in {Live,Cleared,Absent}
        /\ phase="read" /\ name="Andy" /\ email=prior /\ readback=Absent
Built == CASE route="same" -> email                            \* same-version operand
           [] route="clear" -> Cleared                         \* declared field, explicit clear
           [] OTHER -> Absent                                  \* structural put by older schema
HiddenResult == CASE Mode="Drop" \/ (Mode="Pin" /\ route="pin") -> Built
            [] Mode="Reseed" /\ email=Cleared -> Live
            [] Mode="Forget" /\ email=Cleared -> Absent
            [] Mode="Invent" /\ email=Absent -> Live
            [] Mode="Rekey" /\ email=Live -> [email EXCEPT !.id = 8]
            [] Mode="Reset" /\ email=Cleared -> [email EXCEPT !.height = 1]
            [] OTHER -> email
Result == CASE Mode="Replace" /\ route="replace" -> email
            [] Mode="Override" /\ route="clear" -> email
            [] Mode="Operand" /\ route="same" -> Absent
            [] OTHER -> IF Hidden THEN HiddenResult ELSE Built
Write == /\ phase="read" /\ phase'="committed" /\ name'="Andrew"
         /\ email'=Result /\ UNCHANGED <<prior,route,readback>>
Reopen == /\ phase="committed" /\ phase'="done"
          /\ readback'=(IF Mode="Reload" /\ Hidden THEN Absent ELSE email)
          /\ UNCHANGED <<prior,route,name,email>>
Next == Write \/ Reopen
Expected == IF route="replace" THEN Absent ELSE IF route="clear" THEN Cleared ELSE prior
INV_Parts == /\ (phase#"read" => name="Andrew" /\ email=Expected)
             /\ (phase="done" => readback=Expected)
Spec == Init /\ [][Next]_vars
================================================================================
