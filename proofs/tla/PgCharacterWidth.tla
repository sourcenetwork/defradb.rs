--------------------------- MODULE PgCharacterWidth ---------------------------
\* A SQL client creates a table with character columns.
\* The backing string type cannot enforce a character bound or fixed-width padding.
\* Reject the table instead of storing unbounded values in those columns.
\* Rust: crates/database/pg-compat/src/bridge/ddl.rs
\* `translate_create_table`
EXTENDS Naturals                                               \* Count calls and distinguish request shapes.
CONSTANT Fault                                                 \* Each red run changes one decision.
VARIABLES phase, kind, width, later, result                          \* Track one request and the observable outcome.
vars == <<phase, kind, width, later, result>>                           \* Keep every input fixed while deciding.
fixed == kind \in {"char", "character"}                                   \* Both names imply padding even without a width.
limited == fixed \/ (kind # "text" /\ width # "omitted")                  \* Any explicit bound requires unsupported enforcement.
refused == IF ~limited THEN Fault = "unbounded"                            \* Preserve unbounded text and varying forms.
           ELSE Fault # kind /\ ~(Fault = "default" /\ width = "omitted")  \* Reject every spelling including default-width CHAR.
                /\ ~(Fault = "first" /\ later)                             \* Check every column.
Init == /\ phase = "start"                                      \* The request has not run yet.
        /\ kind \in {"text", "varchar", "varying", "long", "char", "character"}   \* Include short and long type names.
        /\ width \in {"omitted", "two", "eight"}                            \* A fixed column can use its default width.
        /\ kind = "text" => width = "omitted"                              \* TEXT takes no width here.
        /\ later \in BOOLEAN                                               \* A valid column can precede the constrained one.
        /\ result = "pending"                                    \* No outcome has been reported.
Next == /\ phase = "start"                                       \* Decide exactly once.
        /\ phase' = "done"                                      \* The result is now visible to the caller.
        /\ UNCHANGED <<kind, width, later>>                                \* The same request supplies the answer.
        /\ result' = IF refused THEN <<"42601", Fault = "leak">>           \* Reject without publishing the earlier column.
                     ELSE <<"created", TRUE>>                             \* Unrestricted strings retain their full value.
\* Do not expose an unconstrained string where the client declared a constraint.
INV_Width == phase = "done" =>                         \* Only a finished request has a result.
    result = IF width = "omitted" /\ kind \notin {"char", "character"} THEN <<"created", TRUE>> ELSE <<"42601", FALSE>>   \* Fixed width always needs padding.
Spec == Init /\ [][Next]_vars                                      \* Waiting between steps leaves the decision unchanged.
=============================================================================
