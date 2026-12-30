--------------------------- MODULE PgTypeAliases ---------------------------
\* A PostgreSQL client can declare columns using short or long type names.
\* A shorter spelling must never change a field name or type. Text must never become a number.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs sql_type_to_defra, column_to_sdl_field
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, spelling, column, result                          \* Track one request and the observable outcome.
vars == <<phase, spelling, column, result>>                           \* Keep every input fixed while deciding.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ spelling \in {"BOOL", "BOOLEAN", "INT2", "SMALLINT", "INT4", "INTEGER", "TEXT"}  \* Parse one column.
        /\ column \in {"a", "b"}                                    \* Its name is independent of the spelling.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<spelling, column>>                                \* The same request supplies the answer.
        /\ result' = [name |-> IF Fault = "rename" THEN "a" ELSE column,   \* Preserve the column identifier.
                       kind |-> CASE spelling = "BOOL" /\ Fault = "bool" -> "String"  \* Drop the Boolean alias.
                               [] spelling = "INT2" /\ Fault = "int2" -> "String"  \* Drop the short integer alias.
                               [] spelling \in {"BOOLEAN", "BOOL"} -> "Boolean"  \* Map the Boolean family.
                               [] spelling = "TEXT" /\ Fault # "text" -> "String"  \* Preserve text.
                               [] OTHER -> "Int"]                           \* The remaining spellings denote integers.
\* The field keeps its name and the type determined by its SQL family.
INV_FieldKind == phase = "done" =>                         \* Only a finished request has a result.
    result = [name |-> column, kind |-> CASE spelling \in {"INT2", "SMALLINT", "INT4", "INTEGER"} -> "Int"  \* Both integer pairs agree.
                                       [] spelling = "TEXT" -> "String"      \* Text never becomes numeric.
                                       [] OTHER -> "Boolean"]                \* Only Boolean spellings remain.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
