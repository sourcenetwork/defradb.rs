--------------------------- MODULE PgFloatPrecision ---------------------------
\* A PostgreSQL client declares a floating column and later asks for its stored value.
\* Single precision must round where double precision does not, with matching wire types.
\* An out-of-range precision must not create a table.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`, `column_to_sdl_field`, `sql_type_to_defra`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, decl, bits, result                          \* Track one request and the observable outcome.
vars == <<phase, decl, bits, result>>                           \* Keep every input fixed while deciding.
invalid == decl = "bits" /\ (bits = 0 \/ bits > 53)                      \* Only explicit precision has bounds.
narrow == CASE decl = "bits" -> bits <= (IF Fault = "low" THEN 23 ELSE IF Fault = "high" THEN 25 ELSE 24)  \* The split is after bit 24.
            [] decl = "float" -> Fault = "bare"                       \* Unqualified FLOAT is double precision.
            [] OTHER -> decl \in {"real", "float4"} /\ Fault # decl      \* Both narrow aliases choose the same storage.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ decl \in {"real", "float4", "float", "float8", "double", "bits"}     \* Include all supported PostgreSQL spellings.
        /\ bits \in {0, 1, 24, 25, 53, 54}                              \* Check both boundaries and the adjacent valid precisions.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<decl, bits>>                                \* The same request supplies the answer.
        /\ result' = IF invalid /\ Fault # "accept" THEN <<"error", 0, 0>>   \* Reject before the table exists.
                     ELSE IF narrow THEN <<"created", IF Fault = "oid" THEN 701 ELSE 700, IF Fault = "store" THEN 16777217 ELSE 16777216>>  \* Single precision rounds down by one.
                     ELSE <<"created", 701, 16777217>>                   \* A double keeps this integer exact.
\* Check table creation, reported type and stored number together at each boundary.
INV_Precision == phase = "done" =>                         \* Only a finished request has a result.
    result = IF decl = "bits" /\ bits \in {0, 54} THEN <<"error", 0, 0>>  \* Neither invalid endpoint publishes a type.
             ELSE IF decl \in {"real", "float4"} \/ (decl = "bits" /\ bits \in {1, 24}) THEN <<"created", 700, 16777216>>  \* The narrow spellings agree.
             ELSE <<"created", 701, 16777217>>                              \* Every other valid spelling uses double precision.
Spec == Init /\ [][Next]_vars                                    \* Waiting cannot alter a declaration.
===============================================================================
