------------------------- MODULE ReturningColumns -------------------------
\* A PostgreSQL client asks which columns a write will return, or issues the write itself.
\* The listener must never dispatch a write or report a partial row with an unbound name, even on conflict.
\* It must never split a quoted identifier, refuse a real document ID, or confuse a missing column with a syntax error.
\* Rust: crates/database/pg-compat/src/handler/mod.rs
\* `validate_returning`, `returning_collection`
\* Rust: crates/database/pg-compat/src/handler/protocol.rs build_field_infos_for_describe
\* Rust: crates/database/pg-compat/src/bridge/dml.rs translate_returning
EXTENDS Naturals, Sequences                                      \* requested columns in SQL order
CONSTANT Mode                                                    \* single binding fault
VARIABLES phase, fields, op, code, calls, rows                   \* wire reply and dispatches
vars == <<phase,fields,op,code,calls,rows>>                       \* entire state
Init == /\ phase="bind" /\ op \in {"insert","update","delete","upsert","describe"} \* shared target
        /\ fields \in {<<"absent">>,<<"name","absent">>,<<"absent","name">>,<<"name">>,<<"name","_docID">>,<<"name _docID">>} \* a quoted name is one item
        /\ calls=0 /\ rows = <<>> /\ code=""                     \* nothing dispatched
Known == {"name","_docID"}                                      \* schema plus system column
Valid == \A i \in DOMAIN fields : fields[i] \in Known            \* every identifier must bind
Bind == /\ phase="bind" /\ phase'="dispatch"                    \* before any executor work
        /\ LET checked == IF Mode="First" THEN {1} ELSE DOMAIN fields \* must include trailing names
               allowed == IF Mode="System" THEN {"name"} ELSE Known \* system fields are valid
               accepted == (\A i \in checked : fields[i] \in allowed) \/ (Mode="Split" /\ fields= <<"name _docID">>) \* don't split quoted names
                           \/ (Mode="Upsert" /\ op="upsert") \/ (Mode="Describe" /\ op="describe") \* all paths
           IN code'=(IF accepted THEN "" ELSE IF Mode="Syntax" THEN "42601" ELSE "42703") \* missing column
        /\ UNCHANGED <<fields,op,calls,rows>>                     \* no write while binding
Dispatch == /\ phase="dispatch" /\ phase'="done"                 \* report returned fields
            /\ calls'=(IF op#"describe" /\ (code="" \/ Mode="Late") THEN 1 ELSE 0) \* no failed dispatch
            /\ rows'=(IF calls'=1 /\ code="" THEN <<fields>> ELSE <<>>) \* preserve ordered result
            /\ UNCHANGED <<op,code,fields>>                      \* same request
Next == Bind \/ Dispatch                                         \* terminal reply
\* Unknown names produce undefined-column errors before any mutation, and describe never dispatches.
INV_Binding == phase="done" =>                                  \* result and side effects
    /\ code=(IF Valid THEN "" ELSE "42703")                       \* exact SQLSTATE
    /\ calls=(IF Valid /\ op#"describe" THEN 1 ELSE 0)             \* reject before dispatch
    /\ rows=(IF calls=1 THEN <<fields>> ELSE <<>>)                \* never return a partial row
Spec == Init /\ [][Next]_vars \* A refusal and a successful dispatch both finish the request.
================================================================================
